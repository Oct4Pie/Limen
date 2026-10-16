use std::collections::VecDeque;

use anyhow::{Context, Result, bail};

use super::{Descriptor, DescriptorChain, GuestAddressSpace, MmioAction, MmioTransport};

const DEVICE_ID: u32 = 1;
const RX_QUEUE: u16 = 0;
const TX_QUEUE: u16 = 1;
const QUEUE_SIZE: u16 = 256;
const FEATURE_MAC: u64 = 1 << 5;
// Modern virtio-net uses the 12-byte v1 header whenever VIRTIO_F_VERSION_1 is
// negotiated, even when merged receive buffers are not offered.
const NET_HEADER_SIZE: usize = 12;
pub(super) const MAX_PACKET_SIZE: usize = 65_535;
// A NAT backend can produce frames faster than a busy guest drains its receive
// ring. Real hardware drops the excess rather than growing without bound, so
// the host-side backlog is capped the same way.
const MAX_PENDING_RX_FRAMES: usize = 512;

pub(crate) const GUEST_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 1];
const PEER_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 2];
const PEER_IP: [u8; 4] = [192, 0, 2, 1];

pub(crate) trait NetworkBackend {
    fn transmit(&mut self, frame: &[u8], pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()>;

    fn poll(&mut self, _pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()> {
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct DeterministicNetworkBackend;

impl NetworkBackend for DeterministicNetworkBackend {
    fn transmit(&mut self, frame: &[u8], pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()> {
        if frame.len() < 14 {
            bail!("Ethernet frame is shorter than its header");
        }
        let reply = match u16::from_be_bytes([frame[12], frame[13]]) {
            0x0806 => arp_reply(frame),
            0x0800 => icmp_reply(frame),
            _ => None,
        };
        if let Some(reply) = reply {
            pending_rx.push_back(reply);
        }
        Ok(())
    }
}

pub(crate) struct NetDevice {
    transport: MmioTransport,
    backend: Box<dyn NetworkBackend>,
    pending_rx: VecDeque<Vec<u8>>,
    dropped_rx: u64,
}

impl NetDevice {
    pub(crate) fn deterministic() -> Self {
        Self::new(Box::<DeterministicNetworkBackend>::default())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn internet() -> Result<Self> {
        Ok(Self::new(Box::new(
            super::slirp::SlirpNetworkBackend::new()?
        )))
    }

    pub(crate) fn new(backend: Box<dyn NetworkBackend>) -> Self {
        Self {
            transport: MmioTransport::new(DEVICE_ID, FEATURE_MAC, &[QUEUE_SIZE, QUEUE_SIZE]),
            backend,
            pending_rx: VecDeque::new(),
            dropped_rx: 0,
        }
    }

    pub(crate) fn read(&self, offset: u64, size: usize) -> Result<u64> {
        if offset < 0x100 {
            return Ok(u64::from(self.transport.read(offset, size)?));
        }
        read_config(&GUEST_MAC, offset - 0x100, size)
    }

    pub(crate) fn write(
        &mut self,
        offset: u64,
        size: usize,
        value: u64,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        if offset >= 0x100 {
            bail!("virtio-net configuration is read-only");
        }
        let value: u32 = value
            .try_into()
            .map_err(|_| anyhow::anyhow!("virtio-net MMIO write does not fit u32"))?;
        match self.transport.write(offset, size, value)? {
            MmioAction::None => {}
            MmioAction::Reset => self.pending_rx.clear(),
            MmioAction::Notify(RX_QUEUE) => self.flush_rx(memory)?,
            MmioAction::Notify(TX_QUEUE) => self.process_tx(memory)?,
            MmioAction::Notify(queue) => bail!("unknown virtio-net queue {queue}"),
        }
        Ok(())
    }

    pub(crate) fn interrupt_asserted(&self) -> bool {
        self.transport.interrupt_asserted()
    }

    fn process_tx(&mut self, memory: &mut impl GuestAddressSpace) -> Result<()> {
        loop {
            let chain = self.transport.queue_mut(TX_QUEUE)?.pop_available(memory)?;
            let Some(chain) = chain else {
                break;
            };
            let packet = read_chain(memory, &chain)?;
            if packet.len() < NET_HEADER_SIZE {
                bail!("virtio-net transmit buffer omits the device header");
            }
            self.backend
                .transmit(&packet[NET_HEADER_SIZE..], &mut self.pending_rx)?;
            // ACKs can make slirp emit another window of TCP data. Deliver it
            // before consuming the next ACK, rather than accumulating replies
            // across the entire TX queue while this vCPU waits for its kick.
            self.flush_rx(memory)?;
            self.trim_pending_rx();
            let notify = self
                .transport
                .queue_mut(TX_QUEUE)?
                .add_used(memory, chain.head, 0)?;
            if notify {
                self.transport.raise_used_interrupt();
            }
        }
        self.flush_rx(memory)
    }

    pub(crate) fn pump_backend(&mut self, memory: &mut impl GuestAddressSpace) -> Result<()> {
        // A guest may refill without kicking (the device never suppresses
        // kicks, but notifications are advisory). Retry the existing backlog
        // first. Do not read more host data while that backlog is blocked.
        self.flush_rx(memory)?;
        if !self.pending_rx.is_empty() || !self.transport.queue_ready(RX_QUEUE)? {
            return Ok(());
        }
        self.backend.poll(&mut self.pending_rx)?;
        self.flush_rx(memory)?;
        self.trim_pending_rx();
        Ok(())
    }

    fn trim_pending_rx(&mut self) {
        while self.pending_rx.len() > MAX_PENDING_RX_FRAMES {
            self.pending_rx.pop_back();
            self.dropped_rx = self.dropped_rx.saturating_add(1);
            if self.dropped_rx.is_power_of_two() {
                eprintln!(
                    "virtio-net dropped {} received frames: RX backlog full after delivery (host burst or guest RX starvation)",
                    self.dropped_rx
                );
            }
        }
    }

    fn flush_rx(&mut self, memory: &mut impl GuestAddressSpace) -> Result<()> {
        if !self.transport.queue_ready(RX_QUEUE)? {
            return Ok(());
        }
        while let Some(frame) = self.pending_rx.front() {
            if frame.len() > MAX_PACKET_SIZE {
                bail!("network backend returned an oversized packet");
            }
            let chain = self.transport.queue_mut(RX_QUEUE)?.pop_available(memory)?;
            let Some(chain) = chain else {
                break;
            };
            let mut packet = vec![0_u8; NET_HEADER_SIZE];
            packet[10..12].copy_from_slice(&1_u16.to_le_bytes());
            packet.extend_from_slice(frame);
            write_chain(memory, &chain, &packet)?;
            self.pending_rx.pop_front();
            let written = u32::try_from(packet.len()).context("received packet length overflow")?;
            let notify = self
                .transport
                .queue_mut(RX_QUEUE)?
                .add_used(memory, chain.head, written)?;
            if notify {
                self.transport.raise_used_interrupt();
            }
        }
        Ok(())
    }
}

fn read_config(config: &[u8], offset: u64, size: usize) -> Result<u64> {
    if !matches!(size, 1 | 2 | 4) || !offset.is_multiple_of(size as u64) {
        bail!("invalid virtio-net config read: offset={offset:#x}, size={size}");
    }
    let start: usize = offset
        .try_into()
        .context("network config offset overflow")?;
    let end = start
        .checked_add(size)
        .context("network config range overflow")?;
    let bytes = config
        .get(start..end)
        .context("virtio-net config read exceeds MAC address")?;
    let mut value = [0_u8; 8];
    value[..size].copy_from_slice(bytes);
    Ok(u64::from_le_bytes(value))
}

fn descriptor_bytes(descriptors: &[Descriptor]) -> Result<usize> {
    descriptors.iter().try_fold(0_usize, |total, descriptor| {
        let length: usize = descriptor.length.try_into()?;
        let total = total.checked_add(length).context("packet size overflow")?;
        if total > MAX_PACKET_SIZE + NET_HEADER_SIZE {
            bail!("virtio-net packet exceeds maximum size");
        }
        Ok(total)
    })
}

fn read_chain(memory: &impl GuestAddressSpace, chain: &DescriptorChain) -> Result<Vec<u8>> {
    if chain
        .descriptors
        .iter()
        .any(|descriptor| descriptor.writable)
    {
        bail!("virtio-net transmit chain contains a writable descriptor");
    }
    let mut bytes = Vec::with_capacity(descriptor_bytes(&chain.descriptors)?);
    for descriptor in &chain.descriptors {
        let length: usize = descriptor.length.try_into()?;
        let start = bytes.len();
        bytes.resize(start + length, 0);
        memory.read(descriptor.address, &mut bytes[start..])?;
    }
    Ok(bytes)
}

fn write_chain(
    memory: &mut impl GuestAddressSpace,
    chain: &DescriptorChain,
    bytes: &[u8],
) -> Result<()> {
    if chain
        .descriptors
        .iter()
        .any(|descriptor| !descriptor.writable)
    {
        bail!("virtio-net receive chain contains a readable descriptor");
    }
    let capacity = descriptor_bytes(&chain.descriptors)?;
    if capacity < bytes.len() {
        bail!("virtio-net receive buffer is smaller than packet");
    }
    let mut consumed = 0;
    for descriptor in &chain.descriptors {
        if consumed == bytes.len() {
            break;
        }
        let length: usize = descriptor.length.try_into()?;
        let count = length.min(bytes.len() - consumed);
        memory.write(descriptor.address, &bytes[consumed..consumed + count])?;
        consumed += count;
    }
    Ok(())
}

fn arp_reply(frame: &[u8]) -> Option<Vec<u8>> {
    if frame.len() < 42
        || frame[14..20] != [0, 1, 8, 0, 6, 4]
        || frame[20..22] != [0, 1]
        || frame[38..42] != PEER_IP
    {
        return None;
    }
    let sender_mac: [u8; 6] = frame[22..28].try_into().ok()?;
    let sender_ip: [u8; 4] = frame[28..32].try_into().ok()?;
    let mut reply = vec![0_u8; 42];
    reply[0..6].copy_from_slice(&sender_mac);
    reply[6..12].copy_from_slice(&PEER_MAC);
    reply[12..14].copy_from_slice(&0x0806_u16.to_be_bytes());
    reply[14..20].copy_from_slice(&[0, 1, 8, 0, 6, 4]);
    reply[20..22].copy_from_slice(&2_u16.to_be_bytes());
    reply[22..28].copy_from_slice(&PEER_MAC);
    reply[28..32].copy_from_slice(&PEER_IP);
    reply[32..38].copy_from_slice(&sender_mac);
    reply[38..42].copy_from_slice(&sender_ip);
    Some(reply)
}

fn icmp_reply(frame: &[u8]) -> Option<Vec<u8>> {
    if frame.len() < 42 || frame[23] != 1 || frame[30..34] != PEER_IP {
        return None;
    }
    let ihl = usize::from(frame[14] & 0x0f) * 4;
    if ihl < 20 || frame.len() < 14 + ihl + 8 || frame[14 + ihl] != 8 {
        return None;
    }
    let mut reply = frame.to_vec();
    reply[0..6].copy_from_slice(&frame[6..12]);
    reply[6..12].copy_from_slice(&PEER_MAC);
    reply[26..30].copy_from_slice(&PEER_IP);
    reply[30..34].copy_from_slice(&frame[26..30]);
    reply[24..26].fill(0);
    let ip_checksum = checksum(&reply[14..14 + ihl]);
    reply[24..26].copy_from_slice(&ip_checksum.to_be_bytes());
    let icmp = 14 + ihl;
    reply[icmp] = 0;
    reply[icmp + 2..icmp + 4].fill(0);
    let icmp_checksum = checksum(&reply[icmp..]);
    reply[icmp + 2..icmp + 4].copy_from_slice(&icmp_checksum.to_be_bytes());
    Some(reply)
}

fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0_u32;
    for pair in bytes.chunks(2) {
        let word = if pair.len() == 2 {
            u16::from_be_bytes([pair[0], pair[1]])
        } else {
            u16::from(pair[0]) << 8
        };
        sum += u32::from(word);
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !u16::try_from((sum & 0xffff) + (sum >> 16)).expect("folded checksum fits u16")
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESC: usize = 0x1000;
    const AVAIL: usize = 0x6000;
    const USED: usize = 0x8000;
    const DATA: usize = 0x10000;

    struct Memory(Vec<u8>);

    impl GuestAddressSpace for Memory {
        fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
            let start = usize::try_from(address)?;
            bytes.copy_from_slice(
                self.0
                    .get(start..start + bytes.len())
                    .context("test read")?,
            );
            Ok(())
        }

        fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
            let start = usize::try_from(address)?;
            self.0
                .get_mut(start..start + bytes.len())
                .context("test write")?
                .copy_from_slice(bytes);
            Ok(())
        }
    }

    fn rx_queue(device: &mut NetDevice, size: u16, capacity: u32) -> Memory {
        let mut memory = Memory(vec![0; 4 * 1024 * 1024]);
        let queue = device.transport.queue_mut(RX_QUEUE).unwrap();
        queue.set_size(u32::from(size)).unwrap();
        queue.set_descriptor_low(DESC.try_into().unwrap()).unwrap();
        queue.set_driver_low(AVAIL.try_into().unwrap()).unwrap();
        queue.set_device_low(USED.try_into().unwrap()).unwrap();
        queue.set_ready(1).unwrap();
        for index in 0..usize::from(size) {
            let descriptor = DESC + index * 16;
            memory.0[descriptor..descriptor + 8]
                .copy_from_slice(&u64::try_from(DATA + index * 2048).unwrap().to_le_bytes());
            memory.0[descriptor + 8..descriptor + 12].copy_from_slice(&capacity.to_le_bytes());
            memory.0[descriptor + 12..descriptor + 14].copy_from_slice(&2_u16.to_le_bytes());
            memory.0[AVAIL + 4 + index * 2..AVAIL + 6 + index * 2]
                .copy_from_slice(&u16::try_from(index).unwrap().to_le_bytes());
        }
        memory.0[AVAIL + 2..AVAIL + 4].copy_from_slice(&size.to_le_bytes());
        memory
    }

    struct Burst(usize);

    impl NetworkBackend for Burst {
        fn transmit(&mut self, _: &[u8], _: &mut VecDeque<Vec<u8>>) -> Result<()> {
            Ok(())
        }
        fn poll(&mut self, pending: &mut VecDeque<Vec<u8>>) -> Result<()> {
            pending.extend((0..self.0).map(|i| u32::try_from(i).unwrap().to_le_bytes().to_vec()));
            self.0 = 0;
            Ok(())
        }
    }

    #[test]
    fn delivers_burst_before_capping_backlog_and_retries_refill_without_kick() {
        let mut device = NetDevice::new(Box::new(Burst(600)));
        let mut memory = rx_queue(&mut device, 256, 2048);
        device.pump_backend(&mut memory).unwrap();
        assert_eq!(device.dropped_rx, 0); // Old code discards 88 despite 256 ready buffers.
        assert_eq!(device.pending_rx.len(), 344);
        assert!(device.interrupt_asserted());
        memory.0[AVAIL + 2..AVAIL + 4].copy_from_slice(&512_u16.to_le_bytes());
        device.pump_backend(&mut memory).unwrap();
        assert_eq!(device.pending_rx.len(), 88);
        assert_eq!(
            &memory.0[DATA + NET_HEADER_SIZE..DATA + NET_HEADER_SIZE + 4],
            &256_u32.to_le_bytes()
        );
    }

    #[test]
    fn blocked_backlog_defers_backend_poll_and_preserves_oldest_frames() {
        let mut device = NetDevice::new(Box::new(Burst(600)));
        let mut memory = rx_queue(&mut device, 256, 2048);
        memory.0[AVAIL + 2..AVAIL + 4].fill(0);
        device.pump_backend(&mut memory).unwrap();
        assert_eq!(device.dropped_rx, 88);
        assert_eq!(device.pending_rx.front().unwrap(), &0_u32.to_le_bytes());
        device.backend = Box::new(Burst(100));
        device.pump_backend(&mut memory).unwrap();
        assert_eq!(device.dropped_rx, 88);
        assert_eq!(device.pending_rx.len(), 512);
    }

    #[test]
    fn replies_to_arp_for_peer_address() {
        let mut frame = vec![0_u8; 42];
        frame[6..12].copy_from_slice(&GUEST_MAC);
        frame[12..14].copy_from_slice(&0x0806_u16.to_be_bytes());
        frame[14..20].copy_from_slice(&[0, 1, 8, 0, 6, 4]);
        frame[20..22].copy_from_slice(&1_u16.to_be_bytes());
        frame[22..28].copy_from_slice(&GUEST_MAC);
        frame[28..32].copy_from_slice(&[192, 0, 2, 2]);
        frame[38..42].copy_from_slice(&PEER_IP);
        let reply = arp_reply(&frame).unwrap();
        assert_eq!(&reply[0..6], &GUEST_MAC);
        assert_eq!(&reply[22..28], &PEER_MAC);
        assert_eq!(&reply[20..22], &[0, 2]);
    }

    #[test]
    fn internet_checksum_matches_known_header() {
        let header = [
            0x45, 0, 0, 0x54, 0x12, 0x34, 0, 0, 0x40, 1, 0, 0, 192, 0, 2, 2, 192, 0, 2, 1,
        ];
        assert_eq!(checksum(&header), 0xe471);
    }
}
