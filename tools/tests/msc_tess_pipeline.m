// SPDX-License-Identifier: MIT.
// Builds Metal 4 mesh render pipelines from MSC tessellation-emulation
// libraries dumped by KK patch 0219 (LIMEN_KK_MSC_EMULATION_PROBE_DIR), the
// way the converter's companion IRRuntimeNewGeometryTessellationEmulationPipeline
// builds them for Metal 3:
//   object = VS "<entry>.dxil_irconverter_object_shader" (tessellationEnabled),
//            statically linked with the stage-in and hull functions;
//   mesh   = the domain library's passthrough for the output primitive,
//            statically linked with the tessellator and domain functions;
//   fragment unchanged (absent for depth-only pipelines).
// The object function is named after the DXIL entry point ("main"), not the
// converter entry name, so it is looked up by suffix. Run with
// MTL_DEBUG_LAYER=1: without the validation layer a missing function can still
// return a pipeline object.
// Prints one JSON line per pipeline and a summary. Creation only; no draw.
//
//   msc-tess-pipeline DUMP_DIR [LIMIT]
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

static id<MTLLibrary> library(id<MTLDevice> device, NSString *path, NSError **error) {
   NSData *data = [NSData dataWithContentsOfFile:path];
   if (!data) return nil;
   dispatch_data_t bytes = dispatch_data_create(data.bytes, data.length, nil, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
   return [device newLibraryWithData:bytes error:error];
}

static MTL4FunctionDescriptor *function(id<MTLLibrary> lib, NSString *name, MTLFunctionConstantValues *constants) {
   MTL4LibraryFunctionDescriptor *fn = [MTL4LibraryFunctionDescriptor new];
   fn.library = lib;
   fn.name = name;
   if (!constants) return fn;
   MTL4SpecializedFunctionDescriptor *special = [MTL4SpecializedFunctionDescriptor new];
   special.functionDescriptor = fn;
   special.constantValues = constants;
   return special;
}

static NSDictionary *json(NSString *path) {
   NSData *data = [NSData dataWithContentsOfFile:path];
   return data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
}

int main(int argc, const char **argv) {
   @autoreleasepool {
      if (argc < 2) { fprintf(stderr, "usage: %s DUMP_DIR [LIMIT]\n", argv[0]); return 2; }
      NSString *dir = @(argv[1]);
      NSUInteger limit = argc > 2 ? (NSUInteger)atoi(argv[2]) : NSUIntegerMax;
      id<MTLDevice> device = MTLCreateSystemDefaultDevice();
      NSError *error = nil;
      id<MTL4Compiler> compiler = [device newCompilerWithDescriptor:[MTL4CompilerDescriptor new] error:&error];
      if (!compiler) { fprintf(stderr, "compiler: %s\n", error.description.UTF8String); return 1; }
      NSMutableArray *prefixes = [NSMutableArray array];
      for (NSString *name in [[NSFileManager defaultManager] contentsOfDirectoryAtPath:dir error:nil])
         if ([name hasSuffix:@"-s1.json"])
            [prefixes addObject:[name substringToIndex:name.length - 8]];
      [prefixes sortUsingSelector:@selector(compare:)];
      NSMutableDictionary<NSString *, NSNumber *> *summary = [NSMutableDictionary dictionary];
      NSUInteger done = 0;
      for (NSString *prefix in prefixes) {
         if (done++ >= limit) break;
         @autoreleasepool {
            NSString *base = [dir stringByAppendingPathComponent:prefix];
            NSDictionary *vs = json([base stringByAppendingString:@"-s0.json"]);
            NSDictionary *hs = json([base stringByAppendingString:@"-s1.json"]);
            NSDictionary *fs = json([base stringByAppendingString:@"-s4.json"]);
            NSString *result = @"created";
            NSString *detail = @"";
            id<MTLLibrary> vsLib = library(device, [base stringByAppendingString:@"-s0.metallib"], &error);
            id<MTLLibrary> stageIn = library(device, [base stringByAppendingString:@"-s0-stagein.metallib"], &error);
            id<MTLLibrary> hsLib = library(device, [base stringByAppendingString:@"-s1.metallib"], &error);
            id<MTLLibrary> dsLib = library(device, [base stringByAppendingString:@"-s2.metallib"], &error);
            id<MTLLibrary> fsLib = fs ? library(device, [base stringByAppendingString:@"-s4.metallib"], &error) : nil;
            if (!vs || !hs || !vsLib || !stageIn || !hsLib || !dsLib || (fs && !fsLib)) {
               result = @"library";
               detail = error.localizedDescription ?: @"missing file";
            } else {
               int vsOutput = [vs[@"vertex_output_size"] intValue];
               float maxFactor = [hs[@"max_factor"] floatValue];
               unsigned primitive = [hs[@"output_primitive"] unsignedIntValue];
               NSString *passthrough = primitive == 1 ? @"irconverter_domain_shader_point_passthrough" :
                  primitive == 2 ? @"irconverter_domain_shader_line_passthrough" :
                  @"irconverter_domain_shader_triangle_passthrough";
               BOOL yes = YES;
               MTLFunctionConstantValues *objectConstants = [MTLFunctionConstantValues new];
               [objectConstants setConstantValue:&yes type:MTLDataTypeBool withName:@"tessellationEnabled"];
               MTLFunctionConstantValues *hullConstants = [MTLFunctionConstantValues new];
               [hullConstants setConstantValue:&vsOutput type:MTLDataTypeInt withName:@"vertex_shader_output_size_fc"];
               [hullConstants setConstantValue:&maxFactor type:MTLDataTypeFloat withName:@"max_tessellation_factor_fc"];
               MTL4MeshRenderPipelineDescriptor *desc = [MTL4MeshRenderPipelineDescriptor new];
               NSString *object = nil;
               for (NSString *name in vsLib.functionNames)
                  if ([name hasSuffix:@".dxil_irconverter_object_shader"]) object = name;
               desc.objectFunctionDescriptor = function(vsLib, object ?: @"(missing)", objectConstants);
               desc.meshFunctionDescriptor = function(dsLib, passthrough, nil);
               if (fsLib) desc.fragmentFunctionDescriptor = function(fsLib, fs[@"entry"], nil);
               MTL4StaticLinkingDescriptor *objectLinks = [MTL4StaticLinkingDescriptor new];
               objectLinks.functionDescriptors = @[function(stageIn, @"irconverter_stage_in_shader", nil),
                                                   function(hsLib, @"irconverter_hull_shader", hullConstants)];
               desc.objectStaticLinkingDescriptor = objectLinks;
               MTL4StaticLinkingDescriptor *meshLinks = [MTL4StaticLinkingDescriptor new];
               meshLinks.functionDescriptors = @[function(hsLib, @"irconverter_tessellator", hullConstants),
                                                 function(dsLib, @"irconverter_dxil_domain_shader", nil)];
               desc.meshStaticLinkingDescriptor = meshLinks;
               NSArray *formats = fs[@"formats"] ?: @[];
               for (NSUInteger i = 0; i < formats.count; i++)
                  desc.colorAttachments[i].pixelFormat = (MTLPixelFormat)[formats[i] unsignedIntegerValue];
               desc.rasterSampleCount = fs ? [fs[@"samples"] unsignedIntegerValue] : 1;
               error = nil;
               NSDate *start = [NSDate date];
               id<MTLRenderPipelineState> pso = [compiler newRenderPipelineStateWithDescriptor:desc
                                                                           compilerTaskOptions:nil error:&error];
               double ms = -start.timeIntervalSinceNow * 1000;
               if (!pso) {
                  result = @"pipeline";
                  detail = error.localizedDescription ?: @"";
               } else {
                  detail = [NSString stringWithFormat:@"%.1f ms", ms];
               }
            }
            summary[result] = @(summary[result].unsignedIntegerValue + 1);
            NSDictionary *line = @{@"pipeline": prefix, @"result": result, @"detail": detail};
            NSData *out = [NSJSONSerialization dataWithJSONObject:line options:0 error:nil];
            printf("%.*s\n", (int)out.length, (const char *)out.bytes);
         }
      }
      NSData *out = [NSJSONSerialization dataWithJSONObject:@{@"summary": summary} options:0 error:nil];
      printf("%.*s\n", (int)out.length, (const char *)out.bytes);
      return summary[@"created"].unsignedIntegerValue == done ? 0 : 1;
   }
}
