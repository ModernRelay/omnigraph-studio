#!/usr/bin/env python3
"""script/reads-steps.py pairs the steps of two `script/measure-frames --reads` files by name and
occurrence, so a step added to the scenario leaves the others comparable, and `check` names each
required step that measured nothing. Run without a server, on files shaped as the snapshot
example writes them.

    python3 script/test_reads_steps.py
"""

import importlib.machinery
import importlib.util
import json
import pathlib
import subprocess
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "script" / "reads-steps.py"


def load(name, path):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    spec = importlib.util.spec_from_loader(name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


STEPS = load("reads_steps", SCRIPT)


def step(name, asked, sent=None, timed_out=False, reads=()):
    return {
        "step": name,
        "asked": asked,
        "sent": asked if sent is None else sent,
        "first_ms": 700.0 if asked else None,
        "settled_ms": 1400.0 if asked else None,
        "timed_out": timed_out,
        "reads": [{"count": n, "what": what, "asker": "View(Table)", "answered": "Sent"} for what, n in reads],
    }


OPEN = "studio_graph::OpenType"
PAGE = "studio_graph::OpenNodePage"

# The scenario before and after the sideways scroll was added as its third step.
BEFORE = [step("start", 5), step(OPEN, 13), step(PAGE, 5, 4), step("head", 4), step("click", 0)]
AFTER = [step("start", 5), step(OPEN, 13), step("scroll", 4), step(PAGE, 5, 4), step("head", 4),
         step("click", 6, 2, reads=[("studio_node", 1)])]


class Keys(unittest.TestCase):
    def test_a_name_seen_again_is_keyed_by_its_occurrence(self):
        steps = [step("click", 1), step("scroll", 0), step("click", 2), step("click", 3)]
        self.assertEqual(list(STEPS.keyed(steps)), ["click", "scroll", "click #2", "click #3"])
        self.assertEqual(STEPS.keyed(steps)["click #2"]["asked"], 2)


class Pairs(unittest.TestCase):
    def test_a_step_added_in_the_middle_pairs_the_others_by_name(self):
        pairs = [(key, b and b["step"], a and a["step"]) for key, b, a in STEPS.paired(BEFORE, AFTER)]
        self.assertEqual(pairs, [
            ("start", "start", "start"),
            (OPEN, OPEN, OPEN),
            ("scroll", None, "scroll"),
            (PAGE, PAGE, PAGE),
            ("head", "head", "head"),
            ("click", "click", "click"),
        ])

    def test_a_step_removed_stays_where_it_was(self):
        keys = [(key, a is None) for key, _, a in STEPS.paired(AFTER, BEFORE)]
        self.assertEqual(keys[2], ("scroll", True))
        self.assertEqual([key for key, _ in keys], ["start", OPEN, "scroll", PAGE, "head", "click"])

    def test_a_second_occurrence_pairs_with_the_second(self):
        before = [step("click", 1), step("click", 2)]
        after = [step("click", 1), step("head", 4), step("click", 3)]
        pairs = [(key, b and b["asked"], a and a["asked"]) for key, b, a in STEPS.paired(before, after)]
        self.assertEqual(pairs, [("click", 1, 1), ("head", None, 4), ("click #2", 2, 3)])

    def test_the_comparison_prints_each_step_once_and_marks_one_side(self):
        text = "\n".join(STEPS.compare(BEFORE, AFTER))
        self.assertIn("\nscroll: sent - -> 4, asked - -> 4", text)
        self.assertIn("(only after)", text)
        self.assertIn(f"\n{PAGE}: sent 4 -> 4, asked 5 -> 5", text)
        self.assertIn("\nclick: sent 0 -> 2, asked 0 -> 6", text)
        self.assertIn("studio_node", text)
        self.assertNotIn("no such step", text)
        heads = [line for line in text.splitlines() if line and not line.startswith(" ")]
        self.assertEqual(len(heads), 6)


class Check(unittest.TestCase):
    REQUIRED = [OPEN, PAGE, "head", "click=studio_node"]

    def test_a_run_that_read_in_every_required_step_passes(self):
        self.assertEqual(STEPS.silent(AFTER, self.REQUIRED), [])

    def test_a_click_that_read_nothing_is_named(self):
        self.assertEqual(STEPS.silent(BEFORE, self.REQUIRED), ["click (read nothing)"])

    def test_a_step_that_reached_its_cap_is_named(self):
        # The head poll reads while the step waits, so a head that never moved still has reads.
        steps = AFTER[:4] + [step("head", 4, timed_out=True)] + AFTER[5:]
        self.assertEqual(STEPS.silent(steps, self.REQUIRED), ["head (not settled)"])

    def test_a_click_that_missed_while_the_head_poll_read_is_named(self):
        poll = [("studio_head", 1), ("branches", 1), ("snapshot", 1)]
        steps = AFTER[:5] + [step("click", 3, reads=poll)]
        self.assertEqual(STEPS.silent(steps, self.REQUIRED), ["click (read no studio_node)"])

    def test_a_missing_step_is_named(self):
        self.assertEqual(STEPS.silent(AFTER[:5], self.REQUIRED), ["click (no such step)"])


class Command(unittest.TestCase):
    def run_script(self, *args):
        return subprocess.run([sys.executable, str(SCRIPT), *args], capture_output=True, text=True)

    def test_compare_and_check_from_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            before, after = pathlib.Path(tmp, "before.json"), pathlib.Path(tmp, "after.json")
            before.write_text(json.dumps({"latency_ms": 700, "steps": BEFORE}))
            after.write_text(json.dumps({"latency_ms": 700, "steps": AFTER}))

            compared = self.run_script("compare", str(before), str(after))
            self.assertEqual(compared.returncode, 0, compared.stderr)
            self.assertTrue(compared.stdout.startswith("latency 700 ms -> 700 ms"))

            self.assertEqual(self.run_script("check", str(after), *Check.REQUIRED).returncode, 0)
            failed = self.run_script("check", str(before), *Check.REQUIRED)
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("measured nothing: click (read nothing)", failed.stderr)


if __name__ == "__main__":
    unittest.main()
