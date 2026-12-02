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

    def test_dot_segment_limit_is_publicly_explained(self):
        root = pathlib.Path(__file__).resolve().parents[2]
        readme = (root / "README.md").read_text()
        download = (root / "src/files/download.rs").read_text()
        urls = (root / "src/urls.rs").read_text()
        for text in (readme, download, urls):
            self.assertIn("https://url.spec.whatwg.org/#path-state", text)
            self.assertIn("`..`", text)
        self.assertIn("download-by-ID", readme)

    def test_agent_commands_cover_enabled_features(self):
        root = pathlib.Path(__file__).resolve().parents[2]
        instructions = (root / "AGENTS.md").read_text()
        self.assertIn("cargo test --all-targets --all-features", instructions)
        self.assertIn("cargo clippy --all-targets --all-features -- -D warnings", instructions)
        self.assertIn('cargo doc --no-deps --all-features', instructions)


if __name__ == "__main__":
    unittest.main()
