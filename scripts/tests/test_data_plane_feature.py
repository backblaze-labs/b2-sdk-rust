"""The preview data-plane APIs must never become a default Cargo feature."""
import pathlib
import tomllib
import unittest


class DataPlaneFeatureTest(unittest.TestCase):
    def test_data_plane_requires_opt_in(self):
        root = pathlib.Path(__file__).resolve().parents[2]
        with (root / "Cargo.toml").open("rb") as file:
            features = tomllib.load(file)["features"]
        self.assertIn("unstable-data-plane", features)
        self.assertNotIn("unstable-data-plane", features["default"])


if __name__ == "__main__":
    unittest.main()
