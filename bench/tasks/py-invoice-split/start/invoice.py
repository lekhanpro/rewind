def line_total(price, quantity):
    return f"{round(float(price) * float(quantity), 2):.2f}"


def invoice_total(lines, tax_percent):
    net = sum(float(line_total(price, quantity)) for price, quantity in lines)
    tax = round(net * float(tax_percent) / 100, 2)
    return f"{net:.2f}", f"{tax:.2f}", f"{net + tax:.2f}"


def split(total, weights):
    share = float(total) / sum(weights)
    return [f"{round(share * w, 2):.2f}" for w in weights]
