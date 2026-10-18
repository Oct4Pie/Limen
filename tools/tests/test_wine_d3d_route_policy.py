"""Execute the actual loader policy from the carried Wine patch as native C."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class WineRoutePolicyTests(unittest.TestCase):
    def test_actual_c_policy(self):
        patch = (ROOT / 'patches/proton/0010-wine-per-process-d3d-routes.patch').read_text()
        header = '\n'.join(line[1:] for line in patch.splitlines()
                           if line.startswith('+') and not line.startswith('+++'))
        start = header.index('static const WCHAR *limen_choose_route(')
        end = header.index('\n}', start) + 2
        source = '#include <wchar.h>\n#include <assert.h>\ntypedef wchar_t WCHAR;\n'
        source += header[start:end]
        harness = r'''
int main(void) {
    const WCHAR *reason, *chosen;
    for (unsigned int apis = 0; apis < 8; apis++) {
        chosen = limen_choose_route(apis, L"C:\windows\limen\dxvk",
                    L"C:\windows\limen\dxmt", L"C:\windows\limen\wined3d", &reason);
        assert(wcsstr(chosen, apis & 4 ? L"\wined3d" : apis & 1 ? L"\dxvk" : L"\dxmt"));
        assert(*reason);
    }
    chosen = limen_choose_route(3, L"C:\windows\limen\wined3d",
                L"C:\windows\limen\dxvk", L"unused", &reason);
    assert(wcsstr(chosen, L"\dxvk"));
    assert(!wcscmp(reason, L"mixed-apis-d3d11-route-supports-d3d10"));
    chosen = limen_choose_route(3, L"C:\windows\limen\dxvk",
                L"C:\windows\limen\wined3d", L"unused", &reason);
    assert(wcsstr(chosen, L"\wined3d"));
    return 0;
}
'''
        source += harness.replace(chr(92), chr(92) * 2)
        compiler = shutil.which('cc')
        if not compiler:
            self.skipTest('native C compiler unavailable')
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            (path / 'policy.c').write_text(source)
            subprocess.run([compiler, '-Wall', '-Wextra', '-Werror', str(path / 'policy.c'),
                            '-o', str(path / 'policy')], check=True, capture_output=True)
            subprocess.run([str(path / 'policy')], check=True, capture_output=True)


if __name__ == '__main__':
    unittest.main()
