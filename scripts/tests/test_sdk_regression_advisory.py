import copy
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import sdk_regression_advisory as sdk


class AdvisoryTest(unittest.TestCase):
    def setUp(self):
        self.data = dict(revision="a" * 40, paths=[sdk.MAIN + "AetherStreamSlot.kt"],
                         approved=True, manually_redacted=True, multiple_behaviors=True,
                         coverage_gap=True, summary="Wire field change and reconnect cleanup.")
        self.plan = sdk.plan(self.data)
        request, = self.plan["requests"]
        self.labels = dict(contract=True, ui=False, recovery=False, delivery=True)
        self.choice = dict(finish_reason="stop", message=dict(content=json.dumps(self.labels)))
        reply = dict(isError=False, structuredContent=dict(model=sdk.MODEL, choices=[self.choice]))
        self.record = dict(request=request, reply=reply)

    def test_only_add_local_tests(self):
        result = sdk.plan(self.data, [self.record])
        self.assertEqual(result["status"], "review")
        self.assertEqual(result["gaps"], ["delivery"])
        self.assertTrue(any("reconnectSuppresses" in t for t in result["baseline"]))
        self.assertTrue(any("rejectsBlankHost" in t for t in result["suggested"]))
        self.assertEqual(result["priorities"], sorted(set(result["baseline"] + result["suggested"])))
        self.assertEqual(result["requests"], [])
        self.assertNotIn(self.data["revision"], json.dumps(self.plan["requests"]))
        self.assertNotIn(sdk.MAIN, json.dumps(self.plan["requests"]))

    def test_skip_and_invalid(self):
        for flag in ("approved", "manually_redacted", "multiple_behaviors", "coverage_gap"):
            self.assertEqual(sdk.plan(dict(self.data, **{flag: False}))["requests"], [])
        for path in ("README.md", sdk.ROOT + "build.gradle.kts", "../bad.kt", "C:/bad"):
            self.assertFalse(sdk.plan(dict(self.data, paths=[path]))["requests"])
        for summary in ("diff --git a/x b/x", "a\nb", "https://example.test", "token=private"):
            self.assertFalse(sdk.plan(dict(self.data, summary=summary))["requests"])

    def assert_fallback(self, records):
        result = sdk.plan(self.data, records)
        self.assertEqual(result["status"], "fallback")
        self.assertEqual(result["priorities"], self.plan["baseline"])
        self.assertFalse(result["requests"])

    def test_stale_or_conflicting(self):
        changed = copy.deepcopy(self.record)
        changed["reply"]["structuredContent"]["choices"][0]["message"]["content"] = json.dumps(
            dict(self.labels, ui=True))
        for records in ([], [self.record, changed], [None], None):
            self.assert_fallback(records)
        self.data["revision"] = "b" * 40
        self.assert_fallback([self.record])
        self.data["revision"] = "a" * 40
        with patch.object(sdk, "inventory", return_value=(sdk.inventory()[0], "stale")):
            self.assert_fallback([self.record])

    def test_strict_response(self):
        for content in ("{}", "null", json.dumps(dict(self.labels, ui=1)),
                        json.dumps(dict(self.labels, command="run")), '{"ui":true,' + json.dumps(self.labels)[1:]):
            self.choice["message"]["content"] = content
            self.assert_fallback([self.record])
        self.choice["message"]["content"] = json.dumps(self.labels)
        self.choice["finish_reason"] = "length"
        self.assert_fallback([self.record])
        self.choice["finish_reason"] = "stop"
        self.record["reply"]["isError"] = 0
        self.assert_fallback([self.record])


if __name__ == "__main__":
    unittest.main()
