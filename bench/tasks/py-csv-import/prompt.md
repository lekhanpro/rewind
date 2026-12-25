`importer.py` loads customer lists that people export from Excel and other tools. Names lose their accents, addresses with
a line break split into broken rows, and for some files the `email` column is "missing" although it is there. Fix
`load_customers(path)`:

- Files are UTF-8 (with or without a byte order mark), UTF-16 with a byte order mark, or, if they are not valid UTF-8,
  Windows-1252. No character may be lost or replaced. The result must not depend on the locale of the machine.
- Fields follow normal CSV quoting: quoted commas, doubled quotes, and line breaks inside quotes. Line breaks inside a field
  come back exactly as they are in the file.
- The separator is a comma or a semicolon. The header row decides which.
- Header names are matched without regard to case or surrounding spaces. Values are stripped of surrounding spaces.
- Fully empty lines are skipped. A file without an `email` column raises `ValueError`.

It returns a list of dicts keyed by the lower-case header names, as now. Standard library only.
