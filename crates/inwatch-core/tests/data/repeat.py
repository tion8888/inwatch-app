"""Makes repeat.json: repeating events worked out by python-dateutil and Python's time zones.

    python3 repeat.py > repeat.json
"""
import json, random
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo
from dateutil.rrule import rrulestr

MOST = 24
random.seed(5545)
UTC = timezone.utc
ms = lambda t: int(t.timestamp() * 1000)


def instant(t, zone):
    """RFC 5545: a skipped time uses the offset from before the gap, a repeated one is the first."""
    if zone is None:
        return t.replace(tzinfo=UTC)
    return t.replace(tzinfo=ZoneInfo(zone), fold=0).astimezone(UTC)


def case(start, zone, rule, days=1500):
    t = datetime.fromisoformat(start)
    before = instant(t + timedelta(days=days), zone)
    times = []
    for w in rrulestr(rule, dtstart=t):
        i = instant(w, zone)
        if i >= before:
            break
        times.append(ms(i))
    if len(times) > MOST:
        before = instant(datetime.fromtimestamp(times[MOST] / 1000, UTC).replace(tzinfo=None), None)
        times = times[:MOST]
    return {"start": start, "zone": zone, "lines": ["RRULE:" + rule], "before": ms(before), "times": times}


ZONES = ["America/New_York", "Europe/London", "Asia/Kolkata", "Australia/Lord_Howe", "America/Santiago", "Asia/Tokyo", "UTC", None]
DAYS = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"]
out = []
# From RFC 5545, section 3.8.5.3, plus the rules people really use.
for rule in """FREQ=DAILY;COUNT=10
FREQ=DAILY;INTERVAL=2
FREQ=DAILY;INTERVAL=10;COUNT=5
FREQ=YEARLY;BYMONTH=1;BYDAY=SU,MO,TU,WE,TH,FR,SA
FREQ=WEEKLY;COUNT=10
FREQ=WEEKLY;INTERVAL=2;WKST=SU
FREQ=WEEKLY;INTERVAL=2;WKST=SU;BYDAY=MO,WE,FR
FREQ=WEEKLY;INTERVAL=2;COUNT=8;WKST=SU;BYDAY=TU,TH
FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO
FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU
FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR
FREQ=MONTHLY;COUNT=10;BYDAY=1FR
FREQ=MONTHLY;INTERVAL=2;COUNT=10;BYDAY=1SU,-1SU
FREQ=MONTHLY;COUNT=6;BYDAY=-2MO
FREQ=MONTHLY;BYMONTHDAY=-3
FREQ=MONTHLY;BYMONTHDAY=31
FREQ=MONTHLY;BYMONTHDAY=2,15
FREQ=MONTHLY;BYMONTHDAY=1,-1
FREQ=MONTHLY;INTERVAL=18;COUNT=10;BYMONTHDAY=10,11,12,13,14,15
FREQ=MONTHLY;INTERVAL=2;BYDAY=TU
FREQ=YEARLY;COUNT=10;BYMONTH=6,7
FREQ=YEARLY;INTERVAL=3;COUNT=10;BYYEARDAY=1,100,200
FREQ=YEARLY;BYDAY=20MO
FREQ=YEARLY;BYWEEKNO=20;BYDAY=MO
FREQ=YEARLY;BYMONTH=3;BYDAY=TH
FREQ=YEARLY;BYDAY=TH;BYMONTH=6,7,8
FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29
FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=13
FREQ=MONTHLY;BYDAY=SA;BYMONTHDAY=7,8,9,10,11,12,13
FREQ=YEARLY;INTERVAL=4;BYMONTH=11;BYDAY=TU;BYMONTHDAY=2,3,4,5,6,7,8
FREQ=MONTHLY;COUNT=3;BYDAY=TU,WE,TH;BYSETPOS=3
FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-2
FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1
FREQ=MONTHLY
FREQ=YEARLY""".split("\n"):
    for zone in ZONES:
        out.append(case("2024-01-31" if zone is None else "2024-01-31T09:00", zone, rule))
        # A time of day that the clocks skip and repeat.
        out.append(case("2024-02-29" if zone is None else "2024-02-29T01:45", zone, rule, 800))
for _ in range(250):
    zone = random.choice(ZONES)
    f = random.choice(["DAILY", "WEEKLY", "MONTHLY", "YEARLY"])
    r = [f"FREQ={f}", f"INTERVAL={random.randint(1, 5)}"]
    if f == "WEEKLY" and random.random() < 0.8:
        r.append("BYDAY=" + ",".join(random.sample(DAYS, random.randint(1, 5))))
        r.append("WKST=" + random.choice(["MO", "SU"]))
    if f == "MONTHLY":
        r.append(random.choice([f"BYMONTHDAY={random.randint(1, 31)}", f"BYDAY={random.choice([1, 2, 3, 4, -1])}{random.choice(DAYS)}"]))
    if random.random() < 0.3:
        r.append(f"COUNT={random.randint(1, 60)}")
    d = datetime(2023, 1, 1) + timedelta(days=random.randint(0, 1200), minutes=15 * random.randint(0, 95))
    out.append(case(d.strftime("%Y-%m-%d" if zone is None else "%Y-%m-%dT%H:%M"), zone, ";".join(r), random.randint(200, 2000)))
print("[" + ",\n".join(json.dumps(c, separators=(",", ":")) for c in out) + "]")
