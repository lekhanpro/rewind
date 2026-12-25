import unittest
from pathlib import Path

from cart import Cart, needed_for_next, percent_off
from receipt import SAMPLE, render


class Discounts(unittest.TestCase):
    def test_no_discount_below_five(self):
        self.assertEqual(percent_off(4), 0)

    def test_five_get_5_percent(self):
        self.assertEqual(percent_off(5), 5)

    def test_ten_get_10_percent(self):
        self.assertEqual(percent_off(10), 10)

    def test_twenty_five_get_20_percent(self):
        self.assertEqual(percent_off(25), 20)

    def test_hint_for_next_tier(self):
        self.assertEqual(needed_for_next(3), 2)
        self.assertEqual(needed_for_next(8), 2)
        self.assertEqual(needed_for_next(30), 0)


class Totals(unittest.TestCase):
    def test_total(self):
        cart = Cart()
        cart.add("Mug", 1200, 3)
        cart.add("Pencil", 100, 7)
        self.assertEqual(cart.total(), 3600 + 665)

    def test_sample_receipt_is_up_to_date(self):
        saved = Path(__file__).with_name("sample_receipt.txt").read_text()
        self.assertEqual(saved, render(SAMPLE))


if __name__ == "__main__":
    unittest.main()
