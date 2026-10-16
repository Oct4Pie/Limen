"""Compile real Venus resource-creation branches against native error results."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def source(file):
    path = 'src/virtio/vulkan/' + file
    text = subprocess.check_output(['git', '-C', str(ROOT / 'build/upstream/mesa-venus-guest-26.2.3'), 'show', 'HEAD:' + path], text=True)
    if os.environ.get('BEFORE') == '1':
        return text
    with tempfile.TemporaryDirectory() as directory:
        target = Path(directory) / path; target.parent.mkdir(parents=True); target.write_text(text)
        subprocess.run(['git', 'apply', '--include=' + path, str(ROOT / 'patches/mesa/0017-venus-resource-creation-errors.patch')], cwd=directory, check=True)
        return target.read_text()


def body(text, name):
    start = text.index('{', text.index(name + '('))
    return text[start:text.index('\n}\n', start) + 2]


def execute(code):
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / 'fixture.c'; path.write_text(code)
        binary = Path(directory) / 'fixture'
        subprocess.run(['cc', '-std=c11', str(path), '-o', str(binary)], check=True)
        subprocess.run([str(binary)], check=True)


class ResourceErrors(unittest.TestCase):
    def test_cached_requirements_do_not_hide_creation_failure(self):
        for file, name, condition, async_name, sync_name in [
            ('vn_buffer.c', 'vn_buffer_init', 'if (buf->requirements.memory.memoryRequirements.size)', 'vn_async_vkCreateBuffer', 'vn_call_vkCreateBuffer'),
            ('vn_image.c', 'vn_image_init', 'if (cacheable && vn_image_init_reqs_from_cache(dev, img, key))', 'vn_async_vkCreateImage', 'vn_call_vkCreateImage'),
        ]:
            with self.subTest(name=name):
                text = body(source(file), name)
                start = text.index(condition)
                branch = text[start:text.index('\n   }', start) + 5]
                branch = branch.replace(condition, 'if (1)')
                code = '''
#include <assert.h>
#define VK_SUCCESS 0
#define ASYNC(...) ((void)0)
#define SYNC(...) (result)
static int result;
static int cached(void) { BRANCH return 0; }
int main(void) { int results[]={-1,-2,-11}; for(unsigned i=0;i<3;i++){result=results[i];assert(cached()==result);}return 0; }
'''.replace('ASYNC', async_name).replace('SYNC', sync_name).replace('BRANCH', branch)
                execute(code)

    def test_memory_allocation_returns_host_oom(self):
        text = body(source('vn_device_memory.c'), 'vn_device_memory_alloc_simple')
        code = '''
#include <assert.h>
#include <stdbool.h>
#define VK_SUCCESS 0
#define VK_ERROR_OUT_OF_HOST_MEMORY -1
#define VN_PERF(x) false
#define vn_submit_vkAllocateMemory(...) ((void)0)
#define vn_call_vkAllocateMemory(...) -2
typedef int VkDevice; typedef int VkDeviceMemory; typedef int VkMemoryAllocateInfo;
struct vn_device { int primary_ring; }; struct vn_device_memory {bool bo_ring_seqno_valid;unsigned bo_ring_seqno;};
struct vn_ring_submit_command {bool ring_seqno_valid;unsigned ring_seqno;};
static int vn_device_to_handle(void *p) {(void)p;return 1;}
static int vn_device_memory_to_handle(void *p) {(void)p;return 2;}
static int alloc(struct vn_device *dev,struct vn_device_memory *mem,const VkMemoryAllocateInfo *alloc_info) BODY
int main(void){struct vn_device dev={0};struct vn_device_memory mem={0};assert(alloc(&dev,&mem,0)==-2);assert(!mem.bo_ring_seqno_valid);return 0;}
'''.replace('BODY', text)
        execute(code)

    def test_view_error_frees_guest_object_and_returns_null(self):
        for kind, file in [('Buffer', 'vn_buffer.c'), ('Image', 'vn_image.c')]:
            with self.subTest(kind=kind):
                text = body(source(file), 'vn_Create' + kind + 'View')
                # Run the actual host call and cleanup block; allocation setup
                # preceding it supplies this test's one live guest object.
                start = text.index('   Vk' + kind + 'View view_handle =')
                branch = text[start:-1]
                code = '''
#include <assert.h>
#include <stdlib.h>
#include <stdint.h>
#define VK_SUCCESS 0
#define VK_NULL_HANDLE 0
#define vn_async_vkCreateKINDView(...) ((void)0)
#define vn_call_vkCreateKINDView(...) driver_result
#define vn_error(instance,r) (r)
typedef uintptr_t VkKINDView;typedef int VkResult;
static int driver_result,freed,finalized;
static VkKINDView vn_LOWER_view_to_handle(void *v) {return (uintptr_t)v;}
static void vn_object_base_fini(void *v) {(void)v;finalized++;}
static void vk_free(void *a,void *v){(void)a;free(v);freed++;}
struct view {int base;};
static int create(VkKINDView *pView) {struct view *view=calloc(1,sizeof(*view));void *dev=0,*device=0,*alloc=0,*pCreateInfo=0; BRANCH }
int main(void){int errors[]={-1,-2,-11};for(unsigned i=0;i<3;i++){driver_result=errors[i];VkKINDView out=99;assert(create(&out)==driver_result);assert(out==0);}assert(freed==3);assert(finalized==3);return 0;}
'''.replace('KIND', kind).replace('LOWER', kind.lower()).replace('BRANCH', branch)
                execute(code)


if __name__ == '__main__':
    unittest.main()
