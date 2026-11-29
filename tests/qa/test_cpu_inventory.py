# SPDX-License-Identifier: GPL-3.0-or-later
import tempfile
import unittest
from pathlib import Path

from qa.cpu_inventory import (
    build_inventory,
    compact_inventory,
    expand_forms,
    mnemonic_covers_op,
    assembly_fixture_texts,
    parse_fixture_mnemonics,
    parse_native_ops,
    parse_targeted_test_ops,
)

ROOT = Path(__file__).resolve().parents[2]


class CpuInventory(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.inv = build_inventory(ROOT)

    def test_registry_forms_not_heuristic(self):
        self.assertEqual(self.inv.schema, 1)
        self.assertEqual(self.inv.architecture, "x86-64")
        self.assertGreater(self.inv.form_count, 200)
        self.assertGreater(self.inv.operation_count, 100)
        self.assertIn("1", self.inv.by_map)
        self.assertIn("0f", self.inv.by_map)
        self.assertEqual(
            self.inv.form_count,
            sum(self.inv.by_map.values()),
        )

    def test_native_and_shared_partition(self):
        native = set(self.inv.native_ops)
        shared = set(self.inv.shared_semantic_ops)
        ops = set(self.inv.operations)
        self.assertTrue(native)
        self.assertTrue(shared)
        self.assertTrue(native.issubset(ops))
        self.assertTrue(shared.issubset(ops))
        self.assertEqual(native | shared, ops)
        self.assertEqual(native & shared, set())

    def test_unsupported_catalog_separate(self):
        self.assertIn("MMX", self.inv.unsupported_catalog)
        for name in self.inv.unsupported_catalog:
            self.assertNotIn(name.lower(), self.inv.operations)

    def test_expand_count_and_fixtures(self):
        expanded = expand_forms(
            [{"op": "push", "opcode": 0x50, "count": 8, "enc": "op_reg", "size": "q"}]
        )
        self.assertEqual(len(expanded), 8)
        self.assertEqual(expanded[0].opcode, 0x50)
        self.assertEqual(expanded[7].opcode, 0x57)
        mnems = parse_fixture_mnemonics(["00 cb | add bl, cl\n66 01 cb | add bx, cx\n"])
        self.assertEqual(mnems, {"add"})
        self.assertTrue(mnemonic_covers_op("je", "jcc"))
        self.assertTrue(mnemonic_covers_op("imul", "imul2"))

    def test_assembly_fixture_files_are_discovered_without_a_hardcoded_list(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            assembly = root / "new.txt"
            assembly.write_text("c5 f8 77 | vzeroupper\n", encoding="utf-8")
            (root / "dense_vectors.txt").write_text("vzeroupper 0 0 0\n", encoding="utf-8")
            (root / "notes.md").write_text("c5 f8 77 | vzeroupper\n", encoding="utf-8")
            self.assertEqual(assembly_fixture_texts(root.iterdir()), [assembly.read_text()])

    def test_checked_in_avx_fma_and_f16c_rows_count_as_mnemonic_evidence(self):
        missing = set(self.inv.ops_missing_fixture_evidence)
        for op in (
            "fmadd132p",
            "fnmsub231s",
            "gatherdd",
            "gatherqpd",
            "lddqu",
            "maskmovps",
            "movddup",
            "movsldup",
            "pmaskmov",
            "testps",
            "vcvtph2ps",
            "vpsllv",
            "vpsrlv",
        ):
            self.assertNotIn(op, missing)
        self.assertIn("vzeroupper", self.inv.fixture_mnemonics)
        self.assertIn("vfmadd132ps", self.inv.fixture_mnemonics)

    def test_targeted_harness_operations_are_not_reported_missing(self):
        targeted = parse_targeted_test_ops((ROOT / "crates/loader/tests/x86_integer.rs").read_text())
        for op in (
            "cld",
            "cmps",
            "cmpxchg8b",
            "jrcxz",
            "lods",
            "loop",
            "loope",
            "loopne",
            "movs",
            "rcpps",
            "rcpss",
            "rsqrtps",
            "rsqrtss",
            "scas",
            "std",
            "stos",
        ):
            self.assertIn(op, targeted)
        self.assertEqual(self.inv.ops_missing_fixture_evidence, [])

    def test_vex_spelling_aliases_are_exact(self):
        self.assertTrue(mnemonic_covers_op("vfmadd132ps", "fmadd132p"))
        self.assertTrue(mnemonic_covers_op("vfmadd132pd", "fmadd132p"))
        self.assertTrue(mnemonic_covers_op("vfnmsub231ss", "fnmsub231s"))
        self.assertTrue(mnemonic_covers_op("vpgatherdd", "gatherdd"))
        self.assertTrue(mnemonic_covers_op("vgatherdps", "gatherdps"))
        self.assertTrue(mnemonic_covers_op("vpsllvd", "vpsllv"))
        self.assertTrue(mnemonic_covers_op("vpmaskmovq", "pmaskmov"))
        self.assertTrue(mnemonic_covers_op("vtestpd", "testpd"))
        self.assertFalse(mnemonic_covers_op("vfmadd132ps", "fmadd132s"))
        self.assertFalse(mnemonic_covers_op("vpgatherdd", "gatherdq"))
        self.assertFalse(mnemonic_covers_op("vpsllvd", "vpsrlv"))

    def test_compact_and_no_coverage_inflation(self):
        text = compact_inventory(self.inv)
        self.assertIn(f"forms={self.inv.form_count}", text)
        # Notes must deny inflation.
        joined = " ".join(self.inv.notes).lower()
        self.assertIn("does not inflate", joined)


if __name__ == "__main__":
    unittest.main()
