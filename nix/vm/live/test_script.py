import ast
import unittest

import script

SETUP_AND_TESTS = """
start = 1

with subtest("a pane opens"):
    opened = start

between = 2

with subtest("it closes"):
    closed = between

if TERMINAL == "ghostty":
    with subtest("a frozen one goes"):
        frozen = 3

after = 4
"""

OLD, NEW, GONE = "a" * 32, "b" * 32, "c" * 32


def picked(*wanted):
    return [ast.unparse(statement).splitlines()[-1].strip() for statement in script.pick(SETUP_AND_TESTS, wanted)]


class Pick(unittest.TestCase):
    def test_none_wanted_runs_all(self):
        self.assertEqual(picked(), ["start = 1", "opened = start", "between = 2", "closed = between", "frozen = 3", "after = 4"])

    def test_leaves_out_other_subtests_and_what_follows_the_last(self):
        self.assertEqual(picked("closes"), ["start = 1", "between = 2", "closed = between"])

    def test_finds_a_subtest_in_a_condition(self):
        self.assertEqual(picked("frozen"), ["start = 1", "between = 2", "frozen = 3"])

    def test_runs_several_in_the_order_of_the_script(self):
        self.assertEqual(picked("closes", "opens"), ["start = 1", "opened = start", "between = 2", "closed = between"])

    def test_refuses_what_matches_nothing(self):
        with self.assertRaisesRegex(script.Unknown, "(?s)no subtest has 'resizes'.*a pane opens"):
            picked("closes", "resizes")


class Setters(unittest.TestCase):
    def test_tells_which_subtests_set_a_name(self):
        self.assertEqual(script.setters(SETUP_AND_TESTS, "opened"), ["a pane opens"])

    def test_a_name_set_outside_subtests_has_none(self):
        self.assertEqual(script.setters(SETUP_AND_TESTS, "between"), [])


class Rebase(unittest.TestCase):
    def rebase(self, text, booted, exists=False):
        return script.rebase(text, booted, exists=lambda path: exists)

    def test_an_unbuilt_package_is_the_one_the_vm_has(self):
        text, replaced = self.rebase(f"/nix/store/{NEW}-rextile-0.1.0/share/x", f"/nix/store/{OLD}-rextile-0.1.0/share/x")
        self.assertEqual(text, f"/nix/store/{OLD}-rextile-0.1.0/share/x")
        self.assertEqual(replaced, {"rextile-0.1.0"})

    def test_what_is_built_stays(self):
        text = f"/nix/store/{NEW}-report.sh"
        self.assertEqual(self.rebase(text, f"/nix/store/{OLD}-report.sh", exists=True), (text, set()))

    def test_refuses_what_the_vm_never_had(self):
        with self.assertRaisesRegex(script.Unbuilt, "new.toml"):
            self.rebase(f"/nix/store/{GONE}-new.toml", f"/nix/store/{OLD}-old.toml")


if __name__ == "__main__":
    unittest.main()
