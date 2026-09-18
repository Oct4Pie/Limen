use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use anyhow::{Context, Result, anyhow, bail};
use block2::RcBlock;
use objc2::{AnyThread, ClassType};
use objc2_foundation::{NSArray, NSDate, NSFileHandle, NSRunLoop, NSString, NSURL};
use objc2_virtualization::{
    VZFileHandleSerialPortAttachment, VZLinuxBootLoader,
    VZVirtioConsoleDeviceSerialPortConfiguration, VZVirtualMachine, VZVirtualMachineConfiguration,
};

use crate::BootRequest;

// Apple's Objective-C API exposes constructors and message sends as unsafe.
// Keep that exception on this one function instead of weakening the crate.
#[allow(unsafe_code)]
pub(super) fn run(boot: &BootRequest) -> Result<()> {
    let kernel_url = file_url(&boot.kernel, "kernel")?;
    let initrd_url = boot
        .initrd
        .as_deref()
        .map(|path| file_url(path, "initrd"))
        .transpose()?;
    let command_line = NSString::from_str(&boot.command_line);

    // SAFETY: Every Objective-C object below is created through its documented
    // initializer, retained by objc2, and used on this main thread. The only
    // unchecked relationship is a concrete Virtualization.framework class
    // passed to an API expecting its declared superclass.
    unsafe {
        if !VZVirtualMachine::isSupported() {
            bail!("Virtualization.framework reports that virtualization is unavailable");
        }

        let loader = VZLinuxBootLoader::initWithKernelURL(VZLinuxBootLoader::alloc(), &kernel_url);
        loader.setCommandLine(&command_line);
        loader.setInitialRamdiskURL(initrd_url.as_deref());

        let input = NSFileHandle::fileHandleWithStandardInput();
        let output = NSFileHandle::fileHandleWithStandardOutput();
        let attachment =
            VZFileHandleSerialPortAttachment::initWithFileHandleForReading_fileHandleForWriting(
                VZFileHandleSerialPortAttachment::alloc(),
                Some(&input),
                Some(&output),
            );
        let serial = VZVirtioConsoleDeviceSerialPortConfiguration::init(
            VZVirtioConsoleDeviceSerialPortConfiguration::alloc(),
        );
        serial.setAttachment(Some(attachment.as_super()));
        let serial_ports = NSArray::arrayWithObject(serial.as_super());

        let config = VZVirtualMachineConfiguration::new();
        config.setBootLoader(Some(loader.as_super()));
        config.setCPUCount(boot.cpus);
        config.setMemorySize(boot.memory_bytes);
        config.setSerialPorts(&serial_ports);
        config
            .validateWithError()
            .map_err(|error| anyhow!("invalid VM configuration: {error}"))?;

        if boot.validate_only {
            println!(
                "configuration valid: {} vCPU(s), {} MiB",
                boot.cpus,
                boot.memory_bytes / (1024 * 1024)
            );
            return Ok(());
        }

        eprintln!(
            "starting guest: {} vCPU(s), {} MiB; press Ctrl-C to stop",
            boot.cpus,
            boot.memory_bytes / (1024 * 1024)
        );

        let vm = VZVirtualMachine::initWithConfiguration(VZVirtualMachine::alloc(), &config);
        let start_result = Rc::new(RefCell::new(None));
        let callback_result = Rc::clone(&start_result);
        let completion = RcBlock::new(move |error: *mut objc2_foundation::NSError| {
            if error.is_null() {
                *callback_result.borrow_mut() = Some(Ok(()));
            } else {
                // The framework owns this NSError for the duration of the
                // completion callback, so a shared borrow is valid here.
                *callback_result.borrow_mut() = Some(Err(format!("{}", *error)));
            }
        });
        vm.startWithCompletionHandler(&completion);

        // VZVirtualMachine uses the main queue by default. Running the main
        // run loop services the start callback while `vm` remains retained.
        let run_loop = NSRunLoop::currentRunLoop();
        while start_result.borrow().is_none() {
            run_loop.runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
        }
        if let Some(Err(error)) = start_result.borrow_mut().take() {
            bail!("guest failed to start: {error}");
        }

        eprintln!("guest started");
        // Keep servicing VM lifecycle events and serial I/O until the process
        // receives Ctrl-C. Graceful shutdown will arrive with the block image.
        run_loop.run();
    }

    Ok(())
}

fn file_url(path: &Path, label: &str) -> Result<objc2::rc::Retained<NSURL>> {
    let absolute = path
        .canonicalize()
        .with_context(|| format!("could not resolve {label} path {}", path.display()))?;
    let text = absolute
        .to_str()
        .with_context(|| format!("{label} path is not valid UTF-8: {}", absolute.display()))?;
    Ok(NSURL::fileURLWithPath(&NSString::from_str(text)))
}
