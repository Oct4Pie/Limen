use anyhow::{Context, Result};
use limen_xpc::FrameDescription;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandEncoder, MTLDevice, MTLLibrary,
    MTLLoadAction, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRenderCommandEncoder,
    MTLRenderPassDescriptor, MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLSize,
    MTLStoreAction, MTLTexture,
};

/// Encode the presenter's existing source-region copy into an acquired
/// drawable. The caller validates source and drawable bounds and owns the
/// source lease through command-buffer completion.
pub(super) fn encode_drawable_copy(
    render_copy: Option<&RenderCopy>,
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    source: &ProtocolObject<dyn MTLTexture>,
    destination: &ProtocolObject<dyn MTLTexture>,
    frame: &FrameDescription,
) -> Result<()> {
    if let Some(copy) = render_copy {
        return copy.encode(
            command_buffer,
            source,
            destination,
            [frame.source_x, frame.source_y],
        );
    }
    let encoder = command_buffer
        .blitCommandEncoder()
        .context("Metal could not create Home's presentation blit encoder")?;
    unsafe {
        encoder.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
            source,
            0,
            0,
            MTLOrigin { x: frame.source_x as usize, y: frame.source_y as usize, z: 0 },
            MTLSize {
                width: frame.source_width as usize,
                height: frame.source_height as usize,
                depth: 1,
            },
            destination,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
        );
    }
    encoder.endEncoding();
    Ok(())
}

const COPY_SHADER: &str = r"
#include <metal_stdlib>
using namespace metal;

vertex float4 copy_vertex(uint vertex_id [[vertex_id]]) {
    float2 corner = float2(vertex_id == 1 ? 3.0 : -1.0, vertex_id == 2 ? 3.0 : -1.0);
    return float4(corner, 0.0, 1.0);
}

fragment float4 copy_fragment(float4 position [[position]],
                              texture2d<float, access::read> source [[texture(0)]],
                              constant uint2 &origin [[buffer(0)]]) {
    return source.read(uint2(position.xy) + origin);
}
";

pub(super) struct RenderCopy {
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
}

impl RenderCopy {
    pub(super) fn new(device: &ProtocolObject<dyn MTLDevice>) -> Result<Self> {
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(COPY_SHADER), None)
            .context("Metal could not compile Home's presentation copy shader")?;
        let vertex = library
            .newFunctionWithName(&NSString::from_str("copy_vertex"))
            .context("Metal could not find Home's copy vertex function")?;
        let fragment = library
            .newFunctionWithName(&NSString::from_str("copy_fragment"))
            .context("Metal could not find Home's copy fragment function")?;
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setVertexFunction(Some(&vertex));
        descriptor.setFragmentFunction(Some(&fragment));
        // SAFETY: Index zero is the first color attachment.
        let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
        color.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        let pipeline = device
            .newRenderPipelineStateWithDescriptor_error(&descriptor)
            .context("Metal could not create Home's presentation copy pipeline")?;
        Ok(Self { pipeline })
    }

    pub(super) fn encode(
        &self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        source: &ProtocolObject<dyn MTLTexture>,
        destination: &ProtocolObject<dyn MTLTexture>,
        origin: [u32; 2],
    ) -> Result<()> {
        let pass = MTLRenderPassDescriptor::renderPassDescriptor();
        // SAFETY: Index zero is the first color attachment, matching the pipeline.
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(destination));
        color.setLoadAction(MTLLoadAction::DontCare);
        color.setStoreAction(MTLStoreAction::Store);
        let encoder = command_buffer
            .renderCommandEncoderWithDescriptor(&pass)
            .context("Metal could not create Home's presentation render encoder")?;
        encoder.setRenderPipelineState(&self.pipeline);
        // SAFETY: The shader's texture and uint2 are at index zero. Metal
        // copies the eight argument bytes before returning.
        unsafe {
            encoder.setFragmentTexture_atIndex(Some(source), 0);
            encoder.setFragmentBytes_length_atIndex(
                std::ptr::NonNull::from(&origin).cast(),
                std::mem::size_of_val(&origin),
                0,
            );
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        Ok(())
    }
}

const SCALE_SHADER: &str = r"
#include <metal_stdlib>
using namespace metal;

struct ScaleParams {
    float2 origin;
    float2 size;
    float2 output;
    uint taps;
};

vertex float4 scale_vertex(uint vertex_id [[vertex_id]]) {
    float2 corner = float2(vertex_id == 1 ? 3.0 : -1.0, vertex_id == 2 ? 3.0 : -1.0);
    return float4(corner, 0.0, 1.0);
}

// Box filter over each output pixel's source footprint from n x n bilinear taps.
fragment float4 scale_fragment(float4 position [[position]],
                               texture2d<float> source [[texture(0)]],
                               constant ScaleParams &p [[buffer(0)]]) {
    constexpr sampler linear_pixels(coord::pixel, filter::linear, address::clamp_to_edge);
    float2 step = p.size / p.output;
    float2 base = p.origin + (position.xy - 0.5) * step;
    float n = float(p.taps);
    float3 sum = float3(0.0);
    for (uint j = 0; j < p.taps; j++) {
        for (uint i = 0; i < p.taps; i++) {
            float2 offset = (float2(float(i), float(j)) + 0.5) / n;
            sum += source.sample(linear_pixels, base + offset * step).rgb;
        }
    }
    return float4(sum / (n * n), 1.0);
}
";

#[repr(C)]
#[derive(Clone, Copy)]
struct ScaleParams {
    origin: [f32; 2],
    size: [f32; 2],
    output: [f32; 2],
    taps: u32,
    _pad: u32,
}

/// Scaled copy for Picture in Picture: draws the source region into a smaller
/// drawable so Home and the compositor only handle the visible pixels.
pub(super) struct ScaledCopy {
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
}

impl ScaledCopy {
    pub(super) fn new(device: &ProtocolObject<dyn MTLDevice>) -> Result<Self> {
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SCALE_SHADER), None)
            .context("Metal could not compile Home's scaling shader")?;
        let vertex = library
            .newFunctionWithName(&NSString::from_str("scale_vertex"))
            .context("Metal could not find Home's scaling vertex function")?;
        let fragment = library
            .newFunctionWithName(&NSString::from_str("scale_fragment"))
            .context("Metal could not find Home's scaling fragment function")?;
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setVertexFunction(Some(&vertex));
        descriptor.setFragmentFunction(Some(&fragment));
        // SAFETY: Index zero is the first color attachment.
        let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
        color.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        let pipeline = device
            .newRenderPipelineStateWithDescriptor_error(&descriptor)
            .context("Metal could not create Home's scaling pipeline")?;
        Ok(Self { pipeline })
    }

    #[allow(clippy::cast_precision_loss)]
    pub(super) fn encode(
        &self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        source: &ProtocolObject<dyn MTLTexture>,
        destination: &ProtocolObject<dyn MTLTexture>,
        frame: &FrameDescription,
    ) -> Result<()> {
        let output = (
            u32::try_from(destination.width()).unwrap_or(u32::MAX),
            u32::try_from(destination.height()).unwrap_or(u32::MAX),
        );
        let params = ScaleParams {
            origin: [frame.source_x as f32, frame.source_y as f32],
            size: [frame.source_width as f32, frame.source_height as f32],
            output: [output.0 as f32, output.1 as f32],
            taps: limen_app::picture_in_picture::downscale_taps(
                (frame.source_width, frame.source_height),
                output,
            ),
            _pad: 0,
        };
        let pass = MTLRenderPassDescriptor::renderPassDescriptor();
        // SAFETY: Index zero is the first color attachment, matching the pipeline.
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(destination));
        color.setLoadAction(MTLLoadAction::DontCare);
        color.setStoreAction(MTLStoreAction::Store);
        let encoder = command_buffer
            .renderCommandEncoderWithDescriptor(&pass)
            .context("Metal could not create Home's scaling encoder")?;
        encoder.setRenderPipelineState(&self.pipeline);
        // SAFETY: The shader's texture and parameters are at index zero; Metal
        // copies the parameter bytes before returning.
        unsafe {
            encoder.setFragmentTexture_atIndex(Some(source), 0);
            encoder.setFragmentBytes_length_atIndex(
                std::ptr::NonNull::from(&params).cast(),
                std::mem::size_of_val(&params),
                0,
            );
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use limen_xpc::PresentationSurface;
    use objc2_metal::{
        MTLCommandBufferStatus, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLOrigin,
        MTLRegion, MTLSize, MTLStorageMode, MTLTextureDescriptor, MTLTextureUsage,
    };

    #[test]
    #[ignore = "requires a real Metal device"]
    fn home_render_copy_preserves_bgra_and_nonzero_source_origin() -> Result<()> {
        let device = MTLCreateSystemDefaultDevice().context("requires a Metal device")?;
        let queue = device.newCommandQueue().context("create Metal queue")?;
        let copy = RenderCopy::new(&device)?;
        let surface = PresentationSurface::new_bgra(8, 8).map_err(anyhow::Error::msg)?;
        let source = super::super::wrap_surface_texture(&device, &surface)?;
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                4,
                3,
                false,
            )
        };
        descriptor.setStorageMode(MTLStorageMode::Shared);
        descriptor.setUsage(MTLTextureUsage::RenderTarget);
        let destination = device
            .newTextureWithDescriptor(&descriptor)
            .context("create test output texture")?;
        let pixels = std::array::from_fn::<_, 256, _>(|index| index.to_le_bytes()[0]);
        // Each channel and row has a distinct value, including alpha.
        unsafe {
            source.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: 8,
                        height: 8,
                        depth: 1,
                    },
                },
                0,
                std::ptr::NonNull::from(&pixels).cast(),
                32,
            );
        }
        let command_buffer = queue
            .commandBuffer()
            .context("create Metal command buffer")?;
        copy.encode(&command_buffer, &source, &destination, [2, 1])?;
        command_buffer.commit();
        command_buffer.waitUntilCompleted();
        assert_eq!(command_buffer.status(), MTLCommandBufferStatus::Completed);
        let mut output = [0_u8; 48];
        unsafe {
            destination.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::from(&mut output).cast(),
                16,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: 4,
                        height: 3,
                        depth: 1,
                    },
                },
                0,
            );
        }
        for (row, actual) in output.as_chunks::<16>().0.iter().enumerate() {
            let start = (row + 1) * 32 + 2 * 4;
            assert_eq!(actual, &pixels[start..start + 16]);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires a real Metal device"]
    fn scaled_copy_box_filters_the_source_region() -> Result<()> {
        let device = MTLCreateSystemDefaultDevice().context("requires a Metal device")?;
        let queue = device.newCommandQueue().context("create Metal queue")?;
        let copy = ScaledCopy::new(&device)?;
        let surface = PresentationSurface::new_bgra(8, 8).map_err(anyhow::Error::msg)?;
        let source = super::super::wrap_surface_texture(&device, &surface)?;
        // Columns 0-3 black, 4-7 white; scale 8x8 to 2x2.
        let mut pixels = [0_u8; 256];
        for row in 0..8 {
            for column in 4..8 {
                pixels[row * 32 + column * 4..row * 32 + column * 4 + 4].fill(255);
            }
        }
        unsafe {
            source.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: 8,
                        height: 8,
                        depth: 1,
                    },
                },
                0,
                std::ptr::NonNull::from(&pixels).cast(),
                32,
            );
        }
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                2,
                2,
                false,
            )
        };
        descriptor.setStorageMode(MTLStorageMode::Shared);
        descriptor.setUsage(MTLTextureUsage::RenderTarget);
        let destination = device
            .newTextureWithDescriptor(&descriptor)
            .context("create test output texture")?;
        let frame = FrameDescription {
            width: 8,
            height: 8,
            source_x: 0,
            source_y: 0,
            source_width: 8,
            source_height: 8,
            guest_size: None,
            pixel_format: limen_xpc::PixelFormat::Bgra8Unorm,
        };
        let command_buffer = queue
            .commandBuffer()
            .context("create Metal command buffer")?;
        copy.encode(&command_buffer, &source, &destination, &frame)?;
        command_buffer.commit();
        command_buffer.waitUntilCompleted();
        assert_eq!(command_buffer.status(), MTLCommandBufferStatus::Completed);
        let mut output = [0_u8; 16];
        unsafe {
            destination.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::from(&mut output).cast(),
                8,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: 2,
                        height: 2,
                        depth: 1,
                    },
                },
                0,
            );
        }
        for row in output.as_chunks::<8>().0 {
            assert_eq!(&row[..3], &[0, 0, 0]);
            assert_eq!(&row[4..7], &[255, 255, 255]);
            assert_eq!((row[3], row[7]), (255, 255));
        }
        Ok(())
    }
}
