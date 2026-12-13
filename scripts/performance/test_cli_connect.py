"""The CLI connect benchmark's pairing and summary, without a host."""
import unittest

from cli_connect import host_delta, sample, summary


class CliConnect(unittest.TestCase):
    def test_the_counters_read_is_not_charged_to_the_invocation(self):
        before = {"serve.dispatches": 7, "serve.token_lookups": 10, "serve.token_fingerprints": 10,
                  "serve.report_bytes": 100}
        after = {"serve.dispatches": 8, "serve.token_lookups": 13, "serve.token_fingerprints": 13,
                 "serve.report_bytes": 160}
        # One hello and one count, then the after-read itself.
        self.assertEqual(host_delta(before, after), {"serve.dispatches": 1, "serve.token_lookups": 2,
                                                     "serve.token_fingerprints": 2, "serve.report_bytes": 60})

    def test_a_build_without_client_counters_records_nulls(self):
        record = sample(5_000_000, None, {}, {"serve.token_lookups": 1, "serve.token_fingerprints": 1})
        self.assertEqual(record["total_ns"], 5_000_000)
        self.assertIsNone(record["client.connect_to_verified_ns"])
        self.assertEqual(record["host.serve.dispatches"], 0)

    def test_client_counts_are_kept_beside_the_host_deltas(self):
        line = {"exit": 0, "client": {"connect_to_verified_ns": 400_000, "connection_attempts": 1,
                                      "verified_hellos": 1, "dispatches": 1}}
        record = sample(9, line, {}, {"serve.token_lookups": 1, "serve.token_fingerprints": 1})
        self.assertEqual(record["client.connect_to_verified_ns"], 400_000)
        self.assertEqual(record["client.verified_hellos"], 1)
        self.assertIsNone(record["client.probes"])

    def test_the_summary_skips_absent_values(self):
        result = summary([{"total_ns": 3, "client.x": None}, {"total_ns": 1, "client.x": None},
                          {"total_ns": 2, "client.x": None}])
        self.assertEqual(result["total_ns"]["median"], 2)
        self.assertEqual(result["total_ns"]["p95"], 3)
        self.assertNotIn("client.x", result)


if __name__ == "__main__":
    unittest.main()
