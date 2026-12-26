"""Prints a sample receipt. Save it with: python3 receipt.py > sample_receipt.txt"""

from cart import Cart, line_total, needed_for_next, percent_off

SAMPLE = [("Mug", 1200, 3), ("Notebook", 450, 10), ("Pencil", 80, 25)]


def render(items):
    cart = Cart()
    out = []
    for name, price, quantity in items:
        cart.add(name, price, quantity)
        amount = line_total(price, quantity) / 100
        out.append(f"{quantity:>3} x {name:<10} {amount:>8.2f}  {percent_off(quantity)}% off")
        if needed_for_next(quantity):
            out.append(f"      add {needed_for_next(quantity)} more for a bigger discount")
    out.append(f"      {'Total':<10} {cart.total() / 100:>8.2f}")
    return "\n".join(out) + "\n"


if __name__ == "__main__":
    print(render(SAMPLE), end="")
