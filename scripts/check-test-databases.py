"""Keep tests that require an empty database in the first CI pass."""

import re
from pathlib import Path

empty = re.compile(r"#\s*\[\s*sqlx::test\s*\(\s*migrations\s*=\s*false\s*,?\s*\)\s*\]")
function = re.compile(r"\bfn\s+(\w+)")
errors = []
for source in Path("crates").rglob("*.rs"):
    text = source.read_text()
    for attribute in empty.finditer(text):
        test = function.search(text, attribute.end())
        if not test or not test[1].startswith("fresh_db_"):
            line = text.count("\n", 0, attribute.start()) + 1
            errors.append(f"{source}:{line}: prefix migrations = false tests with fresh_db_")
if errors:
    raise SystemExit("\n".join(errors))
