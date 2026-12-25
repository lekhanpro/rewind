def load_customers(path):
    with open(path, errors="ignore") as f:
        lines = f.read().splitlines()
    header = [name.lower() for name in lines[0].split(",")]
    if "email" not in header:
        raise ValueError(f"{path}: no email column")
    customers = []
    for line in lines[1:]:
        if line:
            values = [value.strip().strip('"') for value in line.split(",")]
            customers.append(dict(zip(header, values)))
    return customers
