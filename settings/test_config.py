import importlib.util
import os
import re
import tempfile
import unittest

here = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("s", os.path.join(here, "ascii-orbit-settings.py"))
s = importlib.util.module_from_spec(spec)
spec.loader.exec_module(s)


class T(unittest.TestCase):
    def test_defaults_match_rust(self):
        src = open(os.path.join(here, "..", "src", "config.rs")).read()
        block = src.split('DEFAULTS: &str = "\\', 1)[1].split('";', 1)[0]
        rust = {}
        for line in block.splitlines():
            body, _ = s.strip_comment(line)
            if "=" in body:
                k, v = (x.strip() for x in body.split("=", 1))
                rust[k] = v
        for k, v in rust.items():
            if k == "hud":
                continue
            self.assertEqual(s.parse("")[k], v, k)
        self.assertEqual(set(s.DEFAULTS) - set(rust), set())

    def test_roundtrip_keeps_comments_and_unknown(self):
        text = "# head\nfps = 30   # active\nweird = 1\nring = #f2c879\n"
        out = s.render(text, {"fps": "20", "speed": "1.5", "ring": "#000000"})
        self.assertIn("# head", out)
        self.assertIn("fps = 20  # active", out)
        self.assertIn("weird = 1", out)
        self.assertIn("ring = #000000", out)
        self.assertTrue(out.endswith("speed = 1.5\n"))

    def test_clamp_and_hex(self):
        c = s.parse("fps = 999\nspeed = 0\nring = nope\nplanet_hi = #ABCDEF")
        self.assertEqual((c["fps"], c["speed"], c["ring"]), ("60", "0.4", "#f2c879"))
        self.assertEqual(c["planet_hi"], "#abcdef")

    def test_old_hud_key(self):
        self.assertEqual(s.parse("hud = off")["console"], "off")
        self.assertEqual(s.parse("hud = on")["console"], "mini")

    def test_save_atomic(self):
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "x", "config")
            s.save({"fps": "10"}, p)
            self.assertEqual(s.load(p)["fps"], "10")
            self.assertFalse(os.path.exists(p + ".tmp"))


if __name__ == "__main__":
    unittest.main()
