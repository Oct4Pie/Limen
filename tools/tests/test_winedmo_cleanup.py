"""Execute both exact cleanup hunks with poisoned freed memory, including controls."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class WinedmoCleanupTests(unittest.TestCase):
    def test_both_cleanup_paths_release_filters_before_context(self):
        compiler = shutil.which('clang')
        if not compiler:
            self.skipTest('clang/AddressSanitizer required')
        patch = (Path(__file__).resolve().parents[2] /
                 'patches/proton/0020-winedmo-release-filters-before-context.patch').read_text()
        hunks = patch.split('\n@@ ')[1:]
        self.assertEqual(len(hunks), 2)
        declarations = r'''
#include <stdlib.h>
#define STATUS_SUCCESS 0
#define STATUS_UNSUCCESSFUL 1
#define TRACE(...) ((void)0)
struct context { void *pb; unsigned nb_streams; };
struct stream { void *filter; };
struct demuxer { struct context *ctx; struct stream *streams; void *stream_context; };
struct demuxer_destroy_params { void *context; };
static unsigned filters;
static void av_bsf_free(void **p) { ++filters; *p = NULL; }
static void avio_context_free(void **p) { *p = NULL; }
static void avformat_free_context(struct context *p) { free(p); }
static void mediaconv_demuxer_exit(void) {}
static struct demuxer *allocate(void) {
    struct demuxer *d = calloc(1, sizeof(*d));
    d->ctx = calloc(1, sizeof(*d->ctx)); d->ctx->nb_streams = 2;
    d->streams = calloc(2, sizeof(*d->streams)); return d;
}
'''
        with tempfile.TemporaryDirectory(prefix='winedmo-cleanup-') as directory:
            root = Path(directory)
            for number, hunk in enumerate(hunks):
                for fixed in (False, True):
                    body = '\n'.join(line[1:] for line in hunk.splitlines()[1:]
                                     if line.startswith(' ') or line.startswith('+' if fixed else '-'))
                    if number == 0:
                        function = ('static int cleanup(struct demuxer *demuxer) { int i; goto failed;\n' +
                                    body + '\nmediaconv_demuxer_exit(); return STATUS_UNSUCCESSFUL; }\n')
                    else:
                        function = ('static int cleanup(struct demuxer *demuxer) { int i;\n'
                                    'struct demuxer_destroy_params value = {0}, *params = &value;\n' +
                                    body + '\nreturn STATUS_SUCCESS; }\n')
                    source = root / 'check.c'
                    source.write_text(declarations + function +
                        '\nint main(void) { cleanup(allocate()); return filters != 2; }\n')
                    binary = root / 'check'
                    compiled = subprocess.run([compiler, '-O1', '-g', '-fsanitize=address', str(source), '-o', str(binary)],
                                              capture_output=True, text=True)
                    self.assertEqual(compiled.returncode, 0, compiled.stderr)
                    result = subprocess.run([str(binary)], capture_output=True, text=True)
                    with self.subTest(path=number, fixed=fixed):
                        if fixed:
                            self.assertEqual(result.returncode, 0, result.stderr)
                        else:
                            self.assertNotEqual(result.returncode, 0)
                            self.assertIn('heap-use-after-free', result.stderr)


if __name__ == '__main__':
    unittest.main()
