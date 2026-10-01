from __future__ import annotations

from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
PNEXT_PATCH = ROOT / "patches/virglrenderer/0009-venus-safe-pnext-injection.patch"
KOSMIC_PATCH = ROOT / "patches/kosmickrisp/0001-mtlbuffer-import-export.patch"
KOSMIC_BUILDER = ROOT / "scripts/build-kosmickrisp-host"
SHARED_BLOB_SMOKE = (
    ROOT / "guest/venus-shared-blob-smoke/venus-shared-blob-smoke.c"
)
SHARED_BLOB_RUNNER = ROOT / "scripts/run-kosmickrisp-venus-shared-blob-smoke"


class KosmicKrispSharedBlobContractTests(unittest.TestCase):
    def test_host_backing_alignment_overflow_and_export_lifetime(self) -> None:
        compiler = shutil.which("cc")
        if not compiler:
            self.skipTest("C compiler unavailable")
        patch = (ROOT / "patches/virglrenderer/0010-host-memory-import.patch").read_text()
        header = patch.split("+++ b/src/venus/vkr_host_memory.h\n", 1)[1].split("diff --git", 1)[0]
        header = "\n".join(line[1:] for line in header.splitlines() if line.startswith("+"))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "util").mkdir()
            (root / "vkr_host_memory.h").write_text(header)
            (root / "util/anon_file.h").write_text('''
#include <fcntl.h>
static int os_create_anonymous_file(size_t size, const char *name) {
   (void)name;
   char path[] = "/tmp/limen-shm-test-XXXXXX";
   int fd = mkstemp(path);
   if (fd < 0) return -1;
   unlink(path);
   if (ftruncate(fd, size)) { close(fd); return -1; }
   return fd;
}
''')
            (root / "test.c").write_text('''
#include <assert.h>
#include <string.h>
#define MAX2(a,b) ((a) > (b) ? (a) : (b))
#include "vkr_host_memory.h"
int main(void) {
   assert(!vkr_shm_alloc(0, 4096));
   assert(!vkr_shm_alloc(UINT64_MAX, 4096));
   assert(!vkr_shm_alloc(INT64_MAX, 4096));
   assert(!vkr_shm_alloc(1, UINT64_C(1) << 63));
   assert(!vkr_shm_alloc(1, 65537));
   const size_t alignments[] = {4096, 16384, 65536, 1048576};
   for (unsigned i = 0; i < 4; i++) {
      struct vkr_shm *shm = vkr_shm_alloc(17001, alignments[i]);
      assert(shm);
      size_t alignment = MAX2((size_t)getpagesize(), alignments[i]);
      assert(!((uintptr_t)shm->ptr % alignment));
      assert(!(shm->size % alignment));
      assert(shm->size >= 17001);
      memset(shm->ptr, 0x5a, shm->size);
      int exported = dup(shm->fd);
      assert(exported >= 0);
      size_t size = shm->size;
      vkr_shm_free(shm);
      void *map = mmap(NULL, size, PROT_READ, MAP_SHARED, exported, 0);
      assert(map != MAP_FAILED);
      assert(((unsigned char *)map)[0] == 0x5a);
      assert(((unsigned char *)map)[size-1] == 0x5a);
      munmap(map, size);
      close(exported);
   }
   return 0;
}
''')
            subprocess.run([compiler, "-Wall", "-Wextra", "-Werror", "-I", str(root),
                            str(root / "test.c"), "-o", str(root / "test")], check=True,
                           capture_output=True, text=True)
            subprocess.run([str(root / "test")], check=True, capture_output=True)

    def test_pnext_patch_records_exact_upstream_provenance(self) -> None:
        text = PNEXT_PATCH.read_text(encoding="utf-8")
        self.assertIn("b1fd28f2b68f894dd08fcfd372fb7b973dec321d", text)
        self.assertIn("8ea55ed204d378b2cdbf7c6a05da8d69dd84db8b", text)

    def test_pnext_patch_uses_alias_safe_accessors_for_walk_and_rewrite(self) -> None:
        text = PNEXT_PATCH.read_text(encoding="utf-8")
        self.assertIn("vkr_pnext_get_stype", text)
        self.assertIn("vkr_pnext_get_next", text)
        self.assertIn("vkr_pnext_set_next", text)
        self.assertIn("memcpy(&next", text)
        self.assertIn("memcpy((char *)s + offsetof(VkBaseInStructure, pNext)", text)

        added_direct_writes = re.findall(
            r"^\+.*prev_of_(?:res|export)_info->pNext\s*=", text, re.MULTILINE
        )
        self.assertEqual(added_direct_writes, [])
        self.assertGreaterEqual(text.count("+      vkr_pnext_set_next("), 1)

    def test_kosmic_patch_preserves_metal_memory_class_split(self) -> None:
        text = KOSMIC_PATCH.read_text(encoding="utf-8")
        self.assertIn("VK_EXTERNAL_MEMORY_HANDLE_TYPE_MTLHEAP_BIT_EXT", text)
        self.assertIn("VK_EXTERNAL_MEMORY_HANDLE_TYPE_MTLBUFFER_BIT_EXT", text)
        self.assertIn(
            "pAllocateInfo->memoryTypeIndex != KK_MEMORY_TYPE_DEVICE_LOCAL", text
        )
        self.assertIn(
            "pAllocateInfo->memoryTypeIndex != KK_MEMORY_TYPE_HOST_VISIBLE", text
        )

    def test_rebased_mtlbuffer_patch_uses_upstream_residency_plumbing(self) -> None:
        text = KOSMIC_PATCH.read_text(encoding="utf-8")
        self.assertIn("BITFIELD_BIT(KK_MEMORY_TYPE_DEVICE_LOCAL) |", text)
        self.assertIn("BITFIELD_BIT(KK_MEMORY_TYPE_HOST_VISIBLE)", text)
        self.assertIn("kk_device_add_buffer_to_residency_set(dev, mem->bo->map)", text)
        self.assertNotIn("diff --git a/src/kosmickrisp/vulkan/kk_bo.c", text)
        self.assertNotIn("diff --git a/src/kosmickrisp/vulkan/kk_device.h", text)
        self.assertNotIn("mtl_residency_set_add_allocation", text)

    def test_builder_uses_modernized_baseline_and_reduced_patch_stack(self) -> None:
        text = KOSMIC_BUILDER.read_text(encoding="utf-8")
        self.assertIn("f5cb8ee032adabef599ae892ec4e42d796b84da9", text)
        self.assertIn("0001-mtlbuffer-import-export.patch", text)
        self.assertIn("0003-triangle-line-rasterization.patch", text)
        self.assertNotIn("0002-mtlbuffer-device-local-residency.patch", text)
        self.assertIn("kosmickrisp_mtlbuffer_patch_sha256", text)
        self.assertNotIn("kosmickrisp_device_local_patch_sha256", text)
        self.assertIn("ASTERION_KOSMICKRISP_OUTPUT_DIR", text)

    def test_shared_blob_smoke_targets_non_mappable_exportable_device_memory(self) -> None:
        text = SHARED_BLOB_SMOKE.read_text(encoding="utf-8")
        self.assertIn("VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT", text)
        self.assertIn("VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT", text)
        self.assertIn("VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT", text)
        self.assertRegex(
            text,
            r"find_memory_type\(\s*&mem_props, device_req\.memoryTypeBits,\s*"
            r"VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,\s*"
            r"VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT\)",
        )
        self.assertIn("vkCmdCopyBuffer(cmd, upload, device_buffer", text)
        self.assertIn("vkCmdCopyBuffer(cmd, device_buffer, readback", text)
        self.assertIn("memcmp(readback_map, expected, BUFFER_BYTES)", text)

    def test_runner_rejects_fallback_and_requires_clean_disk_on_success(self) -> None:
        text = SHARED_BLOB_RUNNER.read_text(encoding="utf-8")
        self.assertIn("KosmicKrisp manifest names MoltenVK; refusing fallback", text)
        self.assertIn("ASTERION_VENUS_SHARED_BLOB_ROOT_READONLY", text)
        self.assertIn("runtime.ext4.asterion-unclean", text.replace("$disk", "runtime.ext4"))
        self.assertIn('python3 "$project_dir/tools/ext4_image.py" "$disk" --e2fsck "$e2fsck" --log "$fsck_log"', text)
        self.assertNotIn("grep -Fq '^ASTERION_VENUS_SHARED_BLOB_", text)


if __name__ == "__main__":
    unittest.main()
