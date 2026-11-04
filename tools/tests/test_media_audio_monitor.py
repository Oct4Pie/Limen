from array import array
import math
import unittest
from media_audio_monitor import Signal


class AudioMonitorTests(unittest.TestCase):
    def signal(self, hz=1000, seconds=2, silent=False):
        data = array('h', (0 if silent else int(3000 * math.sin(2 * math.pi * hz * n / 44100))
                          for n in range(int(44100 * seconds)))).tobytes()
        signal = Signal()
        for offset in range(0, len(data), 4096):
            signal.feed(data[offset:offset + 4096])
        return signal.report()

    def test_original_tone_passes(self):
        self.assertTrue(self.signal()['passed'])

    def test_silent_completed_playback_fails(self):
        self.assertFalse(self.signal(silent=True)['passed'])

    def test_truncated_tone_fails(self):
        self.assertFalse(self.signal(seconds=1)['passed'])

    def test_wrong_playback_rate_fails(self):
        self.assertFalse(self.signal(hz=1500)['passed'])


if __name__ == '__main__':
    unittest.main()
