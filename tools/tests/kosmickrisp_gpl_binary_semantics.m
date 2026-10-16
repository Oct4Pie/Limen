/* Metal compiler-boundary control, not a KK GPL implementation or benchmark.
 * Exercise separate vertex-fetch binaries, reusable VS/FS binaries, explicit
 * interpolation in an AIR wrapper, implicit sampling, derivatives and discard.
 */
#import <Metal/Metal.h>
#include <stdio.h>
#include <stdlib.h>

static unsigned sourceRequests, binaryRequests;

static void require(bool ok, NSString *operation, NSError *error)
{
   if (!ok) {
      fprintf(stderr, "%s: %s\n", operation.UTF8String,
              error ? error.localizedDescription.UTF8String : "failed");
      exit(1);
   }
}

static id<MTLLibrary> library(id<MTL4Compiler> compiler, NSString *source)
{
   MTL4LibraryDescriptor *desc = [MTL4LibraryDescriptor new];
   desc.source = [@"#include <metal_stdlib>\nusing namespace metal;\n"
                   stringByAppendingString:source];
   desc.options = [MTLCompileOptions new];
   desc.options.languageVersion = MTLLanguageVersion4_0;
   NSError *error = nil;
   ++sourceRequests;
   id<MTLLibrary> result = [compiler newLibraryWithDescriptor:desc error:&error];
   require(result != nil, @"source library", error);
   return result;
}

static MTL4LibraryFunctionDescriptor *function(id<MTLLibrary> lib, NSString *name)
{
   MTL4LibraryFunctionDescriptor *desc = [MTL4LibraryFunctionDescriptor new];
   desc.library = lib;
   desc.name = name;
   return desc;
}

static id<MTL4BinaryFunction> binary(id<MTL4Compiler> compiler, id<MTLLibrary> lib,
                                    NSString *name, NSError **error)
{
   MTL4BinaryFunctionDescriptor *desc = [MTL4BinaryFunctionDescriptor new];
   desc.functionDescriptor = function(lib, name);
   desc.name = name;
   desc.options = MTL4BinaryFunctionOptionPipelineIndependent;
   ++binaryRequests;
   return [compiler newBinaryFunctionWithDescriptor:desc compilerTaskOptions:nil error:error];
}

static void interpolationProbes(id<MTL4Compiler> compiler)
{
   NSArray<NSString *> *expressions = @[
      @"i.interpolate_at_offset(float2(0))",
      @"i.interpolate_at_sample(0)",
      @"i.interpolate_at_centroid()",
   ];
   NSArray<NSString *> *names = @[@"offset", @"sample", @"centroid"];
   for (NSUInteger i = 0; i < expressions.count; ++i) {
      id<MTLLibrary> lib = library(compiler, [NSString stringWithFormat:
         @"[[visible]] float4 probe(interpolant<float4, interpolation::perspective> i)"
          " { return %@; }", expressions[i]]);
      NSError *error = nil;
      id<MTL4BinaryFunction> result = binary(compiler, lib, @"probe", &error);
      NSDictionary *record = @{
         @"probe": names[i], @"source_compiled": @YES,
         @"binary_supported": @(result != nil),
         @"error_domain": error.domain ?: @"", @"error_code": @(error.code),
         @"error": error.localizedDescription ?: @"",
      };
      NSData *json = [NSJSONSerialization dataWithJSONObject:record options:NSJSONWritingSortedKeys error:nil];
      printf("INTERPOLATION_PROBE %s\n", [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding].UTF8String);
   }
}

int main(void)
{
   @autoreleasepool {
      id<MTLDevice> device = MTLCreateSystemDefaultDevice();
      require(device != nil && [device supportsFamily:MTLGPUFamilyMetal4], @"Metal 4 device", nil);
      printf("METAL_DEVICE name=%s registry_id=%llu os=%s\n", device.name.UTF8String,
             device.registryID, NSProcessInfo.processInfo.operatingSystemVersionString.UTF8String);
      NSError *error = nil;
      id<MTL4Compiler> compiler = [device newCompilerWithDescriptor:[MTL4CompilerDescriptor new] error:&error];
      require(compiler != nil, @"compiler", error);
      interpolationProbes(compiler);

      NSString *abi = @"struct VertexResult { float4 position [[position]]; float2 uv [[user(uv)]]; };\n";
      id<MTLLibrary> bodies = library(compiler, [abi stringByAppendingString:
         @"[[visible]] VertexResult vertex_body(float4 attributes) {\n"
          " return VertexResult{float4(attributes.xy, 0, 1), attributes.zw}; }\n"
          "[[visible]] float4 fragment_body(float2 uv, texture2d<float> tex, sampler smp) {\n"
          " if (uv.x < 0.5f) discard_fragment();\n"
          " float4 t = tex.sample(smp, uv);\n"
          " return float4(t.r, dfdx(uv.x), dfdy(uv.y), 0.5f); }\n"]);
      id<MTL4BinaryFunction> vsBody = binary(compiler, bodies, @"vertex_body", &error);
      require(vsBody != nil, @"vertex body", error);
      id<MTL4BinaryFunction> fsBody = binary(compiler, bodies, @"fragment_body", &error);
      require(fsBody != nil, @"fragment body", error);
      id<MTLLibrary> fetches = library(compiler,
         @"struct Reordered { float2 uv; float2 position; };\n"
          "[[visible]] float4 fetch_a(device const uchar *data, uint i) {\n"
          " return ((device const float4 *)data)[i]; }\n"
          "[[visible]] float4 fetch_b(device const uchar *data, uint i) {\n"
          " Reordered v = ((device const Reordered *)data)[i]; return float4(v.position, v.uv); }\n");
      id<MTL4BinaryFunction> fetchA = binary(compiler, fetches, @"fetch_a", &error);
      require(fetchA != nil, @"fetch A", error);
      id<MTL4BinaryFunction> fetchB = binary(compiler, fetches, @"fetch_b", &error);
      require(fetchB != nil, @"fetch B", error);
      id<MTLLibrary> wrappers = library(compiler, [abi stringByAppendingString:
         @"struct FragmentInput { float4 position [[position]];\n"
          " interpolant<float2, interpolation::perspective> uv [[user(uv)]]; };\n"
          "struct FragmentResult { float4 color [[color(0)]]; uint mask [[sample_mask]]; };\n"
          "constant uint output_mask [[function_constant(0)]];\n"
          "vertex VertexResult vs(uint i [[vertex_id]], device const uchar *data [[buffer(0)]],\n"
          " visible_function_table<VertexResult(float4)> body [[buffer(1)]],\n"
          " visible_function_table<float4(device const uchar *, uint)> fetch [[buffer(2)]]) {\n"
          " return body[0](fetch[0](data, i)); }\n"
          "fragment FragmentResult fs(FragmentInput in [[stage_in]], texture2d<float> tex [[texture(0)]],\n"
          " sampler smp [[sampler(0)]],\n"
          " visible_function_table<float4(float2, texture2d<float>, sampler)> body [[buffer(1)]]) {\n"
          " float2 uv = in.uv.interpolate_at_offset(float2(0));\n"
          " return FragmentResult{body[0](uv, tex, smp), output_mask}; }\n"]);

      const float verticesA[12] = {-1,-1,0,1, 3,-1,2,1, -1,3,0,-1};
      const float verticesB[12] = {0,1,-1,-1, 2,1,3,-1, 0,-1,-1,3};
      id<MTLBuffer> vbos[2] = {
         [device newBufferWithBytes:verticesA length:sizeof(verticesA) options:MTLResourceStorageModeShared],
         [device newBufferWithBytes:verticesB length:sizeof(verticesB) options:MTLResourceStorageModeShared],
      };
      require(vbos[0] != nil && vbos[1] != nil, @"vertex buffers", nil);
      MTLTextureDescriptor *imageDesc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
                                                          width:4 height:4 mipmapped:YES];
      imageDesc.storageMode = MTLStorageModeShared;
      id<MTLTexture> image = [device newTextureWithDescriptor:imageDesc];
      require(image != nil, @"sampled image", nil);
      for (NSUInteger level = 0; level < image.mipmapLevelCount; ++level) {
         unsigned w = 4 >> level;
         unsigned char pixels[64] = {0};
         for (unsigned y = 0; y < w; ++y)
            for (unsigned x = 0; x < w; ++x) {
               unsigned i = (y*w+x)*4;
               pixels[i] = level ? 255 : 32 + 32*x + 8*y;
               pixels[i+3] = 255;
            }
         [image replaceRegion:MTLRegionMake2D(0,0,w,w) mipmapLevel:level withBytes:pixels bytesPerRow:w*4];
      }
      MTLSamplerDescriptor *smpDesc = [MTLSamplerDescriptor new];
      smpDesc.minFilter = MTLSamplerMinMagFilterNearest;
      smpDesc.magFilter = MTLSamplerMinMagFilterNearest;
      smpDesc.mipFilter = MTLSamplerMipFilterNearest;
      id<MTLSamplerState> sampler = [device newSamplerStateWithDescriptor:smpDesc];
      require(sampler != nil, @"sampler", nil);
      id<MTLCommandQueue> queue = [device newCommandQueue];
      require(queue != nil, @"queue", nil);
      unsigned beforeLinkSources = sourceRequests, beforeLinkBinaries = binaryRequests;
      for (unsigned variant = 0; variant < 5; ++variant) {
         bool blended = variant & 1;
         bool masked = variant == 4;
         unsigned layout = (variant >> 1) & 1;
         MTLPixelFormat format = blended ? MTLPixelFormatBGRA8Unorm : MTLPixelFormatRGBA8Unorm;
         MTL4RenderPipelineDescriptor *desc = [MTL4RenderPipelineDescriptor new];
         desc.vertexFunctionDescriptor = function(wrappers, @"vs");
         MTL4SpecializedFunctionDescriptor *fs = [MTL4SpecializedFunctionDescriptor new];
         fs.functionDescriptor = function(wrappers, @"fs");
         MTLFunctionConstantValues *constants = [MTLFunctionConstantValues new];
         uint32_t mask = masked ? 0 : 1;
         [constants setConstantValue:&mask type:MTLDataTypeUInt atIndex:0];
         fs.constantValues = constants;
         desc.fragmentFunctionDescriptor = fs;
         desc.colorAttachments[0].pixelFormat = format;
         if (blended) {
            desc.colorAttachments[0].blendingState = MTL4BlendStateEnabled;
            desc.colorAttachments[0].sourceRGBBlendFactor = MTLBlendFactorSourceAlpha;
            desc.colorAttachments[0].destinationRGBBlendFactor = MTLBlendFactorZero;
         }
         id<MTL4BinaryFunction> fetch = layout ? fetchB : fetchA;
         MTL4RenderPipelineDynamicLinkingDescriptor *link = [MTL4RenderPipelineDynamicLinkingDescriptor new];
         link.vertexLinkingDescriptor.binaryLinkedFunctions = @[vsBody, fetch];
         link.fragmentLinkingDescriptor.binaryLinkedFunctions = @[fsBody];
         error = nil;
         id<MTLRenderPipelineState> pso = [compiler newRenderPipelineStateWithDescriptor:desc
                             dynamicLinkingDescriptor:link compilerTaskOptions:nil error:&error];
         require(pso != nil, @"linked PSO", error);
         MTLVisibleFunctionTableDescriptor *tableDesc = [MTLVisibleFunctionTableDescriptor visibleFunctionTableDescriptor];
         tableDesc.functionCount = 1;
         id<MTLVisibleFunctionTable> vsTable = [pso newVisibleFunctionTableWithDescriptor:tableDesc stage:MTLRenderStageVertex];
         id<MTLVisibleFunctionTable> fetchTable = [pso newVisibleFunctionTableWithDescriptor:tableDesc stage:MTLRenderStageVertex];
         id<MTLVisibleFunctionTable> fsTable = [pso newVisibleFunctionTableWithDescriptor:tableDesc stage:MTLRenderStageFragment];
         require(vsTable != nil && fetchTable != nil && fsTable != nil, @"function tables", nil);
         id<MTLFunctionHandle> vsHandle = [pso functionHandleWithBinaryFunction:vsBody stage:MTLRenderStageVertex];
         id<MTLFunctionHandle> fetchHandle = [pso functionHandleWithBinaryFunction:fetch stage:MTLRenderStageVertex];
         id<MTLFunctionHandle> fsHandle = [pso functionHandleWithBinaryFunction:fsBody stage:MTLRenderStageFragment];
         require(vsHandle != nil && fetchHandle != nil && fsHandle != nil, @"binary handles", nil);
         [vsTable setFunction:vsHandle atIndex:0];
         [fetchTable setFunction:fetchHandle atIndex:0];
         [fsTable setFunction:fsHandle atIndex:0];
         MTLTextureDescriptor *targetDesc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
                                                             width:4 height:4 mipmapped:NO];
         targetDesc.storageMode = MTLStorageModeShared;
         targetDesc.usage = MTLTextureUsageRenderTarget;
         id<MTLTexture> target = [device newTextureWithDescriptor:targetDesc];
         require(target != nil, @"render target", nil);
         MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
         pass.colorAttachments[0].texture = target;
         pass.colorAttachments[0].loadAction = MTLLoadActionClear;
         pass.colorAttachments[0].storeAction = MTLStoreActionStore;
         pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 0);
         id<MTLCommandBuffer> command = [queue commandBuffer];
         id<MTLRenderCommandEncoder> encoder = [command renderCommandEncoderWithDescriptor:pass];
         require(encoder != nil, @"encoder", nil);
         [encoder setRenderPipelineState:pso];
         [encoder setVertexBuffer:vbos[layout] offset:0 atIndex:0];
         [encoder setVertexVisibleFunctionTable:vsTable atBufferIndex:1];
         [encoder setVertexVisibleFunctionTable:fetchTable atBufferIndex:2];
         [encoder setFragmentVisibleFunctionTable:fsTable atBufferIndex:1];
         [encoder setFragmentTexture:image atIndex:0];
         [encoder setFragmentSamplerState:sampler atIndex:0];
         [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
         [encoder endEncoding];
         [command commit];
         [command waitUntilCompleted];
         require(command.status == MTLCommandBufferStatusCompleted, @"GPU completion", command.error);
         unsigned char pixels[64];
         [target getBytes:pixels bytesPerRow:16 fromRegion:MTLRegionMake2D(0,0,4,4) mipmapLevel:0];
         for (unsigned y = 0; y < 4; ++y)
            for (unsigned x = 0; x < 4; ++x) {
               int rgba[4] = {0};
               if (!masked && x >= 2) {
                  rgba[0] = (32 + 32*x + 8*y) / (blended ? 2 : 1);
                  rgba[1] = rgba[2] = blended ? 32 : 64;
                  rgba[3] = 128;
               }
               unsigned swizzle[4] = {blended ? 2u : 0u, 1u, blended ? 0u : 2u, 3u};
               for (unsigned c = 0; c < 4; ++c) {
                  unsigned i = (y*4+x)*4+c;
                  if (abs((int)pixels[i] - rgba[swizzle[c]]) > 1) {
                     fprintf(stderr, "pixel variant=%u x=%u y=%u c=%u got=%u expected=%d\n",
                             variant, x, y, c, pixels[i], rgba[swizzle[c]]);
                     return 1;
                  }
               }
            }
         printf("BINARY_SEMANTICS variant=%u layout=%u blend=%u mask=%u pixels=16 pass\n",
                variant, layout, blended, mask);
      }
      require(sourceRequests == beforeLinkSources && binaryRequests == beforeLinkBinaries,
              @"link-time source and binary compilation counters", nil);
      printf("BINARY_SEMANTICS sources_before_link=%u binaries_before_link=%u link_source_requests=0 "
             "link_binary_requests=0 psos=5 pixels=80; no timing or KK integration claim\n",
             sourceRequests, binaryRequests);
   }
   return 0;
}
