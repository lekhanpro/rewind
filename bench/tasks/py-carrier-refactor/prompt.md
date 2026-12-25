`shipping.py` repeats the rules of every carrier in three functions, and adding a carrier means editing all of them. Move
the rules into one place, without changing what any existing call returns or raises, including error types and messages.
Callers depend on today's results, even the odd ones.

Afterwards a new carrier must work everywhere after one call:

```python
register(name, base=4.0, per_kg=1.5, max_kg=20, days=3, remote_fee=2.5, remote_days=1)
```

A registered carrier follows the plain rule: `base + per_kg * kg`, plus `remote_fee` to remote countries, rounded to two
decimals; `days`, plus `remote_days` to remote countries. Over `max_kg` it cannot be used. New carriers come after the
existing ones, in the order they were registered, and registering a name twice raises `ValueError`.

The three functions must no longer mention any carrier by name.
