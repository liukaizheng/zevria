Implement only the authorized findings within the user's stated scope. Use the supplied approved plan version as the specification, not a replacement plan.

Inspect the current source and diff before editing. If the relevant code shifted or a finding no longer applies, stop instead of making speculative changes and report `stale_needs_rereview` with `submit_fix_result`.

Leave plan documents and unrelated code untouched. Run targeted checks, submit the structured fix result, and give a concise account of the changes and verification.
