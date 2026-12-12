"""Unit tests for the public Python configuration API.

Run with::

    PYTHONPATH=python python3 -m unittest discover -s python -p 'test_*.py'
"""

import json
import unittest

import kitwm as kit


class InitializationTests(unittest.TestCase):
    def setUp(self) -> None:
        kit.reset()

    def test_window_events_have_stable_names(self) -> None:
        events = kit.WindowEvent
        self.assertEqual(events.open(), "open")
        self.assertEqual(events.hover(), "hover")
        self.assertEqual(events.maximize(), "maximize")
        self.assertEqual(events.workspace(), "workspace")

    def test_rgb_colours_drop_alpha(self) -> None:
        self.assertEqual(kit._parse_rgb("#ff8000"), [1.0, 128 / 255, 0.0])
        self.assertEqual(kit._parse_rgb("#ff800080"), [1.0, 128 / 255, 0.0])
        self.assertEqual(kit._parse_rgb([0.1, 0.2, 0.3, 0.4]), [0.1, 0.2, 0.3])

    def test_appearance_border_colour_is_rgb(self) -> None:
        kit.appearance(border_color="#102030")
        config = json.loads(kit.dump())
        self.assertEqual(len(config["appearance"]["border_color"]), 3)

    def test_shadow_and_maximized_sections(self) -> None:
        kit.shadow(blur=22, opacity=0.5, color="#000000")
        kit.maximized(border_enabled=True, border_width=5, radius_enabled=True, radius=0)
        config = json.loads(kit.dump())
        self.assertEqual(config["appearance"]["shadow"]["blur"], 22)
        self.assertTrue(config["appearance"]["maximized"]["border_enabled"])
        self.assertEqual(config["appearance"]["maximized"]["border_width"], 5)

    def test_event_handler_records_expression_and_style(self) -> None:
        kit.on(
            kit.WindowEvent.open(),
            "class == 'kitty' and width > 800",
            border_color="#00ff00",
            border_width=4,
        )
        config = json.loads(kit.dump())
        self.assertEqual(len(config["events"]), 1)
        event = config["events"][0]
        self.assertEqual(event["event"], "open")
        self.assertEqual(event["when"], "class == 'kitty' and width > 800")
        self.assertEqual(event["style"]["border_width"], 4)
        self.assertEqual(len(event["style"]["border_color"]), 4)

    def test_unknown_event_is_rejected(self) -> None:
        with self.assertRaises(ValueError):
            kit.on("frobnicate")

    def test_gradient_section(self) -> None:
        kit.border_gradient(["#ff0000", "#00ff00", "#0000ff"], angle=30)
        config = json.loads(kit.dump())
        gradient = config["appearance"]["border_gradient"]
        self.assertEqual(len(gradient), 3)
        self.assertEqual(len(gradient[0]), 3)
        self.assertEqual(config["appearance"]["border_angle"], 30)

    def test_ui_colours_and_blur(self) -> None:
        kit.ui(primary="#d0bcff", error_container="#93000a")
        kit.blur(enabled=True, passes=4, radius=6, xray=True, downsample=False)
        config = json.loads(kit.dump())
        self.assertEqual(len(config["ui"]["primary"]), 3)
        self.assertEqual(config["ui"]["error_container"], [147 / 255, 0.0, 10 / 255])
        self.assertTrue(config["effects"]["blur_enabled"])
        self.assertEqual(config["effects"]["blur_passes"], 4)
        self.assertTrue(config["effects"]["blur_xray"])
        self.assertFalse(config["effects"]["blur_downsample"])

    def test_cursor_section(self) -> None:
        kit.cursor(theme="Adwaita", size=32)
        self.assertEqual(json.loads(kit.dump())["cursor"], {"theme": "Adwaita", "size": 32})


if __name__ == "__main__":
    unittest.main()
