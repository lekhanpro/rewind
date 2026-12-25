from datetime import date, datetime, time, timedelta, timezone
from zoneinfo import ZoneInfo

from schedule import day_bounds, next_run

U = timezone.utc
NY = "America/New_York"


def utc(*a):
    return datetime(*a, tzinfo=U)


def run(after, at, tz, want):
    got = next_run(after, at, tz)
    assert got == want and got.utcoffset() == timedelta(0), (after, at, tz, got, want)


run(utc(2024, 1, 5, 12), time(9), NY, utc(2024, 1, 5, 14))
run(utc(2024, 1, 5, 14), time(9), NY, utc(2024, 1, 6, 14))  # strictly later
run(utc(2024, 1, 5, 13, 59, 59), time(9), NY, utc(2024, 1, 5, 14))
run(utc(2024, 3, 9, 15), time(9), NY, utc(2024, 3, 10, 13))  # 23 hours on
run(utc(2024, 11, 2, 14), time(9), NY, utc(2024, 11, 3, 14))  # 25 hours on
run(utc(2024, 3, 9, 8), time(2, 30), NY, utc(2024, 3, 10, 7))  # skipped: at the jump
run(utc(2024, 3, 10, 7), time(2, 30), NY, utc(2024, 3, 11, 6, 30))
run(utc(2024, 11, 3, 5), time(1, 30), NY, utc(2024, 11, 3, 5, 30))  # shown twice: the first
run(utc(2024, 11, 3, 5, 30), time(1, 30), NY, utc(2024, 11, 4, 6, 30))
run(utc(2024, 11, 3, 6), time(1, 30), NY, utc(2024, 11, 4, 6, 30))  # between the two
run(utc(2024, 11, 3, 6).astimezone(ZoneInfo(NY)), time(1, 30), NY, utc(2024, 11, 4, 6, 30))
run(utc(2024, 1, 5, 23).astimezone(ZoneInfo("Asia/Tokyo")), time(9), NY, utc(2024, 1, 6, 14))
run(utc(2024, 10, 5, 0), time(2, 15), "Australia/Lord_Howe", utc(2024, 10, 5, 15, 30))  # a 30 minute jump


def day(d, tz, start, end):
    got = day_bounds(d, tz)
    assert tuple(got) == (start, end), (d, tz, got)


day(date(2024, 1, 5), NY, utc(2024, 1, 5, 5), utc(2024, 1, 6, 5))
day(date(2024, 3, 10), NY, utc(2024, 3, 10, 5), utc(2024, 3, 11, 4))
day(date(2024, 11, 3), NY, utc(2024, 11, 3, 4), utc(2024, 11, 4, 5))
# Midnight is skipped, then shown twice.
day(date(2024, 9, 8), "America/Santiago", utc(2024, 9, 8, 4), utc(2024, 9, 9, 3))
day(date(2024, 9, 7), "America/Santiago", utc(2024, 9, 7, 4), utc(2024, 9, 8, 4))
day(date(2024, 11, 3), "America/Havana", utc(2024, 11, 3, 4), utc(2024, 11, 4, 5))
for tz in (NY, "America/Santiago", "Europe/London", "Asia/Kolkata"):
    d = date(2024, 1, 1)
    while d.year == 2024:
        assert day_bounds(d, tz)[1] == day_bounds(d + timedelta(days=1), tz)[0], (d, tz)
        d += timedelta(days=1)
