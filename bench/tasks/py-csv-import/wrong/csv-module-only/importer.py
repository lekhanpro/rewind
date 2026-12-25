import csv


def load_customers(path):
    with open(path, encoding="utf-8-sig", errors="replace") as f:
        sample = f.readline()
        f.seek(0)
        rows = csv.reader(f, delimiter=";" if ";" in sample else ",")
        header = [name.strip().lower() for name in next(rows)]
        if "email" not in header:
            raise ValueError(f"{path}: no email column")
        return [dict(zip(header, (v.strip() for v in row))) for row in rows if row]
