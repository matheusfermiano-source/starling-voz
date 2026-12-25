"""Bringing a player's things over from Starling: the manifest, and the names both sides of the copy use."""

import re
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ANDROID = ROOT / "packaging" / "android"
JAVA = (ANDROID / "java/io/github/juanluci/starling/StarlingImport.java").read_text(encoding="utf-8")
RUST = (ROOT / "crates/sunrise-client/src/starling_import.rs").read_text(encoding="utf-8")
NS = "{http://schemas.android.com/apk/res/android}"


class StarlingImport(unittest.TestCase):
    def test_android_tells_this_app_whether_starling_is_there(self):
        package = re.search(r'PACKAGE = "([^"]+)"', JAVA).group(1)
        queries = ET.parse(ANDROID / "AndroidManifest.xml").getroot().find("queries")
        self.assertIn(package, [p.get(NS + "name") for p in queries.findall("package")])

    def test_the_picker_brings_what_the_game_takes(self):
        def names(pattern, text):
            return re.findall(r'"([^"]+)"', re.search(pattern, text, re.S).group(1))

        taken = [name for const in ("SETTINGS", "CONTENT")
                 for name in names(rf"const {const}: &\[&str\] = &\[(.*?)\];", RUST)]
        taken += [re.search(rf'const {const}: &str = "([^"]+)"', RUST).group(1)
                  for const in ("SERVERS", "PROFILES")]
        self.assertEqual(names(r"BROUGHT = Arrays\.asList\((.*?)\);", JAVA), taken)

    def test_the_copy_is_left_where_the_game_looks(self):
        where = re.search(r'fn picked_dir.*?join\("([^"]+)"\)', RUST, re.S).group(1)
        self.assertIn(f'"{where}"', JAVA)
        self.assertIn(f'"{where}.part"', JAVA)


if __name__ == "__main__":
    unittest.main()
