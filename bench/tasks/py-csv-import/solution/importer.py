import csv
import io


def _decode(data):
    if data.startswith((b"\xff\xfe", b"\xfe\xff")):
        return data.decode("utf-16")
    try:
        return data.decode("utf-8-sig")
    except UnicodeDecodeError:
        # Five bytes mean nothing in Windows-1252. Mapping them like Latin-1 does keeps them, as browsers do.
        return "".join(
            chr(b) if b in (0x81, 0x8D, 0x8F, 0x90, 0x9D) else bytes([b]).decode("cp1252") for b in data
        )


def _separator(text):
    quoted = False
    counts = {",": 0, ";": 0}
    for c in text.lstrip("\r\n"):
        if c == '"':
            quoted = not quoted
        elif not quoted and c in "\r\n":
            break
        elif not quoted and c in counts:
            counts[c] += 1
    return ";" if counts[";"] > counts[","] else ","


def load_customers(path):
    with open(path, "rb") as f:
        text = _decode(f.read())
    rows = csv.reader(io.StringIO(text, newline=""), delimiter=_separator(text))
    rows = (row for row in rows if any(value.strip() for value in row))
    header = [name.strip().lower() for name in next(rows, [])]
    if "email" not in header:
        raise ValueError(f"{path}: no email column")
    return [dict(zip(header, (value.strip() for value in row))) for row in rows]
