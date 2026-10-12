"""Pure layout tests for the persistent Limen desktop setup helper."""

from importlib.machinery import SourceFileLoader
from pathlib import Path
import unittest
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[2]
SETUP = SourceFileLoader(
    "asterion_desktop_setup", str(ROOT / "guest/runtime/asterion-desktop-setup")
).load_module()
NS = {"o": SETUP.OPENBOX_NS_URI}


def tree_from(body: str) -> ET.ElementTree:
    return ET.ElementTree(ET.fromstring(body))


class DesktopSetupTests(unittest.TestCase):
    def test_labwc_binds_forward_and_reverse_window_switching(self):
        config = ET.parse(ROOT / "guest/runtime/labwc-rc.xml")
        actions = {
            binding.attrib["key"]: binding.find("action").attrib["name"]
            for binding in config.findall("keyboard/keybind")
        }
        self.assertEqual(actions["A-Tab"], "NextWindow")
        self.assertEqual(actions["A-S-Tab"], "PreviousWindow")
        self.assertEqual(actions["W-a"], "Execute")
        # Limen's window-bar Home, Windows and Close buttons send these.
        self.assertEqual(actions["W-d"], "ToggleShowDesktop")
        self.assertEqual(actions["W-w"], "ShowMenu")
        self.assertEqual(actions["A-F4"], "Close")

    def test_openbox_gets_window_bar_keys_once_without_replacing_user_binds(self):
        tree = tree_from(
            f'<openbox_config xmlns="{SETUP.OPENBOX_NS_URI}"><keyboard>'
            '<keybind key="A-F4"><action name="Execute"/></keybind>'
            "</keyboard></openbox_config>"
        )
        self.assertTrue(SETUP.ensure_openbox_limen_keybinds(tree))
        self.assertFalse(SETUP.ensure_openbox_limen_keybinds(tree))
        binds = {
            bind.attrib["key"]: bind.find("o:action", NS)
            for bind in tree.findall("o:keyboard/o:keybind", NS)
        }
        self.assertEqual(binds["A-F4"].attrib["name"], "Execute")
        self.assertEqual(binds["W-d"].attrib["name"], "ToggleShowDesktop")
        self.assertEqual(
            binds["W-w"].find("o:menu", NS).text, "client-list-combined-menu"
        )

    def test_first_boot_dock_items_use_current_plank_preferences_group(self):
        setup = (ROOT / "guest/runtime/asterion-desktop-setup").read_text()
        self.assertIn('dest.write_text("[PlankDockItemPreferences]\\n"', setup)
        self.assertNotIn('dest.write_text("[PlankItemsDockItemPreferences]\\n"', setup)

    def test_status_panel_1x_keeps_logical_template(self):
        template = (ROOT / "guest/runtime/tint2rc").read_text()
        self.assertEqual(SETUP.scaled_status_panel(template, 1), template)

    def test_status_panel_2x_scales_clock_and_spacing_with_panel(self):
        template = (ROOT / "guest/runtime/tint2rc").read_text()
        panel = SETUP.scaled_status_panel(template, 2)
        for value in ("panel_size = 100% 60", "time1_font = DejaVu Sans 20",
                      "tooltip_font = DejaVu Sans 20", "clock_padding = 20 0",
                      "systray_icon_size = 36", "panel_padding = 16 6 12",
                      "execp_font = DejaVu Sans 20", "execp_padding = 16 0 8",
                      "execp_icon_w = 32", "execp_icon_h = 32",
                      "button_max_icon_size = 36", "button_padding = 22 0 0"):
            self.assertIn(value, panel)
        self.assertIn("panel_items = CFSEEP", panel)
        self.assertIn("panel_dock = 0", panel)
        self.assertIn("panel_position = top center horizontal", panel)
        self.assertEqual(SETUP.scaled_status_panel(template, 2), panel)
        self.assertEqual(SETUP.scaled_status_panel(template, 1), template)

    def test_small_retina_mode_has_compact_bar_and_readable_icons(self):
        template = (ROOT / "guest/runtime/tint2rc").read_text()
        compact = SETUP.status_panel_for_mode(template, 2, "1288x726")
        self.assertIn("panel_size = 100% 44", compact)
        self.assertIn("time1_format = %a %H:%M", compact)
        self.assertIn("execp_icon_w = 28", compact)
        self.assertIn("button_max_icon_size = 28", compact)
        self.assertIn("execp_font = DejaVu Sans 18", compact)
        self.assertIn("panel_size = 100% 60",
                      SETUP.status_panel_for_mode(template, 2, "3024x1898"))

    def test_status_panel_rejects_untyped_scale(self):
        for scale in (0, 3, -1, "2"):
            with self.assertRaises(ValueError):
                SETUP.scaled_status_panel("", scale)

    def test_desktop_typography_and_wallpaper_contract(self):
        terminal = (ROOT / "guest/runtime/asterion-terminal").read_text()
        desktop = (ROOT / "guest/runtime/pcmanfm-desktop.conf").read_text()
        self.assertIn('-fa "DejaVu Sans Mono"', terminal)
        self.assertIn('-fs 10', terminal)
        self.assertIn('desktop_font=DejaVu Sans 10', desktop)
        self.assertIn('wallpaper_mode=crop', desktop)
        self.assertIn('/usr/share/backgrounds/asterion/asterion-wallpaper.png', desktop)

    def test_only_steam_gets_forced_onscreen_without_moving_the_dock(self):
        tree = tree_from(
            '<openbox_config xmlns="http://openbox.org/3.4/rc">'
            "<margins><bottom>0</bottom></margins><applications/>"
            "</openbox_config>"
        )
        self.assertTrue(SETUP.ensure_openbox_window_safety(tree, 1))
        self.assertEqual(tree.findtext("o:margins/o:bottom", namespaces=NS), "0")
        rule = tree.find("o:applications/o:application", NS)
        self.assertIsNotNone(rule)
        self.assertEqual(rule.attrib, {"class": "steam*", "type": "normal"})
        position = rule.find("o:position", NS)
        self.assertEqual(position.get("force"), "yes")
        self.assertEqual(position.findtext("o:x", namespaces=NS), "center")
        self.assertEqual(position.findtext("o:y", namespaces=NS), "center")
        self.assertEqual(position.findtext("o:monitor", namespaces=NS), "1")
        self.assertFalse(SETUP.ensure_openbox_window_safety(tree, 1))

    def test_legacy_force_every_window_rule_is_removed(self):
        tree = tree_from(
            '<openbox_config xmlns="http://openbox.org/3.4/rc">'
            "<applications>"
            '<application name="*" class="*" type="normal">'
            '<position force="yes"><x>center</x><y>center</y><monitor>1</monitor></position>'
            "</application>"
            "</applications></openbox_config>"
        )
        self.assertTrue(SETUP.ensure_openbox_window_safety(tree, 1))
        rules = tree.findall("o:applications/o:application", NS)
        self.assertFalse(any(rule.get("class") == "*" for rule in rules))
        self.assertTrue(any(rule.get("class") == "steam*" for rule in rules))

    def test_existing_application_rules_and_user_margin_are_preserved(self):
        tree = tree_from(
            '<openbox_config xmlns="http://openbox.org/3.4/rc">'
            "<margins><bottom>96</bottom></margins><applications>"
            '<application class="MyApp"><desktop>1</desktop></application>'
            "</applications></openbox_config>"
        )
        SETUP.ensure_openbox_window_safety(tree, 1)
        self.assertEqual(tree.findtext("o:margins/o:bottom", namespaces=NS), "96")
        custom = tree.find('o:applications/o:application[@class="MyApp"]', NS)
        self.assertEqual(custom.findtext("o:desktop", namespaces=NS), "1")


if __name__ == "__main__":
    unittest.main()
