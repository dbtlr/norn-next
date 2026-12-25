# Interpret a CLI exit code

| Exit | Meaning and next action |
|---|---|
| 0 | Success, including zero matches or a preview. Check the reported outcome before claiming a change. |
| 1 | Runtime or output failure. Check whether a write started. |
| 2 | Invalid request. Correct the arguments. |
| 3 | Inspect `unsatisfied`. The requested answer is incomplete, even if rows are present. |
| 4 | Validation found matching errors across the selected set. Exit 3 takes precedence. |
| 5 | Confirmation declined. |
| 6 | Interrupted publication. Inspect landed targets, cause and the returned plan before continuing. |
| 7 | Outcome unknown. Inspect the actual state before retrying. |
| 8 | Installation check needs an offline or regeneration decision. |
| 9 | Installation blocked. Read the check report and address the refusal. |
| 10 | Release verification failed. Stop and check authentication and archive details. |
| 20 | Unauthorized. Check the token and host configuration. |
| 21 | Unknown vault, unregistered directory or missing token label. Verify selection. |
| 22 | Conflict. Review the cause, changed plan or requested consent. |
| 23 | Request or result too large. Narrow the selection or page size. |
| 24 | Unavailable, including read or preview timeout. Check host and vault status. |
| 25 | Operator action needed. Report the affected path, setting or permission. On `host/audit-unavailable` nothing was written: report the message's remedy. Only the user recovers, replaces or purges history. Never delete its files. |
| 26 | Host defect. Report it. |

For exits 6 and 7, follow [write recovery](recover.md). For token or registration changes check the corresponding list and repeat only if you establish the change did not land.
