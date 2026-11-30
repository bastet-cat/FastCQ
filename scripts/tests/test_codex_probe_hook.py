from __future__ import annotations

import subprocess
import sys
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from codex_probe_hook import handle_event


ROOT = Path(__file__).resolve().parents[2]


class CodexProbeHookTests(unittest.TestCase):
    def setUp(self) -> None:
        self.root_patch = patch("codex_probe_hook.repository_root", return_value=ROOT)
        self.root_patch.start()
        self.addCleanup(self.root_patch.stop)

    def test_post_tool_use_runs_quick_gate_and_returns_feedback_on_failure(self) -> None:
        runner = Mock(return_value=subprocess.CompletedProcess([], 1, "", ""))

        result = handle_event({"cwd": str(ROOT), "hook_event_name": "PostToolUse"}, runner)

        runner.assert_called_once_with("quick", ROOT)
        self.assertIn("systemMessage", result)

    def test_stop_runs_full_gate_and_allows_completion_when_green(self) -> None:
        runner = Mock(return_value=subprocess.CompletedProcess([], 0, "", ""))

        result = handle_event({"cwd": str(ROOT), "hook_event_name": "Stop"}, runner)

        runner.assert_called_once_with("full", ROOT)
        self.assertEqual(result, {"continue": True})

    def test_stop_requests_a_repair_continuation_on_first_failure(self) -> None:
        runner = Mock(return_value=subprocess.CompletedProcess([], 1, "", ""))

        result = handle_event(
            {"cwd": str(ROOT), "hook_event_name": "Stop", "stop_hook_active": False}, runner
        )

        self.assertEqual(result.get("decision"), "block")
        self.assertIn("scripts/check-fastcq.sh full", result.get("reason", ""))

    def test_stop_does_not_create_an_infinite_continuation_loop(self) -> None:
        runner = Mock(return_value=subprocess.CompletedProcess([], 1, "", ""))

        result = handle_event(
            {"cwd": str(ROOT), "hook_event_name": "Stop", "stop_hook_active": True}, runner
        )

        self.assertEqual(result.get("continue"), False)
        self.assertIn("pending acceptance checks", result.get("systemMessage", ""))

    def test_unknown_event_does_not_run_a_gate(self) -> None:
        runner = Mock()

        result = handle_event({"cwd": str(ROOT), "hook_event_name": "SessionStart"}, runner)

        runner.assert_not_called()
        self.assertEqual(result, {"continue": True})

    def test_non_object_event_is_rejected_without_running_a_gate(self) -> None:
        runner = Mock()

        result = handle_event(["not", "an", "event"], runner)

        runner.assert_not_called()
        self.assertEqual(result, {"systemMessage": "FastCQ hook received an invalid event shape."})


if __name__ == "__main__":
    unittest.main()
