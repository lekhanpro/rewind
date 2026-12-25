from datetime import datetime, time, timedelta, timezone
from zoneinfo import ZoneInfo


def _moment(day, at, zone):
    """The first UTC moment on `day` when the clock shows `at` or, if that is skipped, jumps past it."""
    wall = datetime.combine(day, at.replace(tzinfo=None, fold=0))
    first = wall.replace(tzinfo=zone).astimezone(timezone.utc)
    if first.astimezone(zone).replace(tzinfo=None) == wall:
        return first
    # Skipped. The two readings lie on either side of the jump, so search between them.
    low = wall.replace(tzinfo=zone, fold=1).astimezone(timezone.utc)
    high = first
    before = low.astimezone(zone).utcoffset()
    while high - low > timedelta(microseconds=1):
        middle = low + (high - low) / 2
        if middle.astimezone(zone).utcoffset() == before:
            low = middle
        else:
            high = middle
    return high


def next_run(after, at, tz):
    zone = ZoneInfo(tz)
    # Aware datetimes with the same tzinfo compare by wall clock, so compare in UTC.
    after = after.astimezone(timezone.utc)
    # Zones have skipped a whole day, which moves that run up to the next date, so look a little around.
    day = after.astimezone(zone).date() - timedelta(days=1)
    while (run := _moment(day, at, zone)) <= after:
        day += timedelta(days=1)
    return run


def day_bounds(day, tz):
    zone = ZoneInfo(tz)
    return _moment(day, time(), zone), _moment(day + timedelta(days=1), time(), zone)
