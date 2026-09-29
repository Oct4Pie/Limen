import importlib.util
from pathlib import Path
import sys
import tomllib
import unittest


MODULE_PATH = (
    Path(__file__).resolve().parents[2]
    / "guest/runtime/graphics-contract-preflight.py"
)
SPEC = importlib.util.spec_from_file_location("graphics_contract_preflight_test", MODULE_PATH)
assert SPEC and SPEC.loader
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class GraphicsContractPreflightTests(unittest.TestCase):
    def test_accepts_complete_contract(self):
        contract = {
            "minimum_vulkan_api": "1.3.204",
            "vulkan_features": ["descriptorIndexing"],
            "vulkan_extensions": ["VK_KHR_push_descriptor"],
            "vulkan_properties": ["robustBufferAccessUpdateAfterBind"],
            "minimum_vulkan_limits": {"maxViews": 1_000_000},
            "backend_features": ["vulkan"],
        }
        backend = {
            "available": True,
            "features": ["vulkan"],
            "vulkan": {
                "api_version": "1.3.300",
                "features": ["descriptorIndexing"],
                "extensions": ["VK_KHR_push_descriptor"],
                "properties": ["robustBufferAccessUpdateAfterBind"],
                "limits": {"maxViews": 1_000_000},
            },
        }
        self.assertEqual(MODULE.rejection_reasons(contract, backend), [])

    def test_rejects_missing_property_and_limit(self):
        contract = {
            "minimum_vulkan_api": "1.3.204",
            "vulkan_properties": ["robustBufferAccessUpdateAfterBind"],
            "minimum_vulkan_limits": {"maxViews": 1_000_000},
        }
        backend = {
            "available": True,
            "vulkan": {
                "api_version": "1.3.204",
                "properties": [],
                "limits": {"maxViews": 999_999},
            },
        }
        self.assertEqual(
            MODULE.rejection_reasons(contract, backend),
            [
                "missing-property:robustBufferAccessUpdateAfterBind",
                "limit:maxViews:999999<1000000",
            ],
        )

    def test_version_comparison_is_numeric(self):
        self.assertGreater(MODULE.version("1.10"), MODULE.version("1.3.999"))

    def test_real_vkd3d_candidate_contract_is_machine_checkable(self):
        catalogue_path = Path(__file__).resolve().parents[2] / "config/graphics-catalogue.toml"
        with catalogue_path.open("rb") as stream:
            contract = tomllib.load(stream)["qualification_contracts"][
                "vkd3d-proton-3.0.1-3b10bd7a"
            ]
        backend = {
            "available": True,
            "features": list(contract.get("backend_features", [])),
            "vulkan": {
                "api_version": contract["minimum_vulkan_api"],
                "features": list(contract.get("vulkan_features", [])),
                "extensions": list(contract.get("vulkan_extensions", [])),
                "properties": list(contract.get("vulkan_properties", [])),
                "limits": dict(contract.get("minimum_vulkan_limits", {})),
            },
        }
        self.assertEqual(MODULE.rejection_reasons(contract, backend), [])


if __name__ == "__main__":
    unittest.main()
