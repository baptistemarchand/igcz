"""Adaptive arithmetic coding for number columns.

The coder only ever stores yes/no answers ("bits"), each with a probability it
learns as it goes (a range coder, the same design as in LZMA/xz). A number is
turned into a short series of questions:

    1. was the guess exact?                     (yes for most time values)
    2. was the error negative?
    3. how many binary digits does it have?     (asked one "more digits?" at a time)
    4. what are those digits?

Each question has its own probabilities, and there is a separate set per
"context": how big the last two errors were. A calm stretch of flight and a
turbulent one thus learn different odds, and each gets cheaper.

Version 7 (research) keeps the questions and changes what the odds know:

    - they start from a table learned on other flights (prefill_v7.bin), not from 50%;
    - they move fast on their first answers, then at the usual pace (learn);
    - the context also has the time step and the way the altitude moves
      (write_track, write_altitude).
"""

from math import isqrt
from pathlib import Path

PROB_BITS = 11
PROB_ONE = 1 << PROB_BITS
PROB_INIT = PROB_ONE // 2
MOVE = 5  # how fast probabilities follow the data: each answer moves them 1/32 of the way
TOP = 1 << 24
MASK32 = 0xFFFFFFFF

CONTEXTS = 8  # size of the last two errors: 0, 1, 2-3, 4-7, ..., 64+
MAX_DIGITS = 64
LEARNED_DIGITS = 6  # digits after the first one that get learned odds; later ones cost exactly 1 bit

# Version 7 keeps, above the 11 bits of a probability, how many answers it has seen (up to
# SETTLED): a probability moves by 1/(seen + 2) of the way until that is 1/32.
PROB_MASK = PROB_ONE - 1
SETTLED = 30
PROB_MIN, PROB_MAX = 31, PROB_ONE - 31  # what the fast moves may reach
TABLE_SEEN = 6  # a value read from the table starts as if it had seen this many answers
TABLE_DIGITS = 24  # digit counts that the table covers: errors below 2^24


def learn(state, bit):
    """Version 7: the odds `state` (probability and answers seen) after the answer `bit`."""
    p, seen = state & PROB_MASK, state >> PROB_BITS
    if seen >= SETTLED:
        return (SETTLED << PROB_BITS) | (p - (p >> MOVE) if bit else p + ((PROB_ONE - p) >> MOVE))
    rate = seen + 2
    p = p - p // rate if bit else p + (PROB_ONE - p) // rate
    return ((seen + 1) << PROB_BITS) | min(max(p, PROB_MIN), PROB_MAX)


class RangeEncoder:
    def __init__(self):
        self.low = 0
        self.range = MASK32
        self.cache = 0
        self.cache_size = 1
        self.out = bytearray()

    def _shift_low(self):
        low = self.low
        if low < 0xFF000000 or low > MASK32:
            # The top byte is final (or a carry just made it final): write it, plus any pending 0xFF bytes.
            carry = low >> 32
            temp = self.cache
            while True:
                self.out.append((temp + carry) & 0xFF)
                temp = 0xFF
                self.cache_size -= 1
                if self.cache_size == 0:
                    break
            self.cache = (low >> 24) & 0xFF
        self.cache_size += 1
        self.low = (low & 0x00FFFFFF) << 8

    def bit(self, probs, i, bit):
        """Store one yes/no answer using (and then updating) the probability probs[i]."""
        p = probs[i]
        bound = (self.range >> PROB_BITS) * p
        if bit:
            self.low += bound
            self.range -= bound
            probs[i] = p - (p >> MOVE)
        else:
            self.range = bound
            probs[i] = p + ((PROB_ONE - p) >> MOVE)
        while self.range < TOP:
            self.range <<= 8
            self._shift_low()

    def bit_fast(self, probs, i, bit):
        """Version 7: like bit, on odds that also count their answers (learn)."""
        state = probs[i]
        bound = (self.range >> PROB_BITS) * (state & PROB_MASK)
        if bit:
            self.low += bound
            self.range -= bound
        else:
            self.range = bound
        probs[i] = learn(state, bit)
        while self.range < TOP:
            self.range <<= 8
            self._shift_low()

    def direct(self, value, nbits):
        """Store bits that are as likely 0 as 1: exactly one bit each."""
        for k in range(nbits - 1, -1, -1):
            self.range >>= 1
            if (value >> k) & 1:
                self.low += self.range
            while self.range < TOP:
                self.range <<= 8
                self._shift_low()

    def size(self):
        """Bytes written so far, including those still pending."""
        return len(self.out) + self.cache_size

    def finish(self):
        for _ in range(5):
            self._shift_low()
        return bytes(self.out)


class RangeDecoder:
    def __init__(self, data, pos):
        self.data = data
        self.range = MASK32
        self.code = int.from_bytes(data[pos : pos + 5].ljust(5, b"\0"), "big")
        self.pos = pos + 5

    def _next_byte(self):
        b = self.data[self.pos] if self.pos < len(self.data) else 0
        self.pos += 1
        return b

    def bit(self, probs, i):
        p = probs[i]
        bound = (self.range >> PROB_BITS) * p
        if self.code < bound:
            self.range = bound
            probs[i] = p + ((PROB_ONE - p) >> MOVE)
            b = 0
        else:
            self.code -= bound
            self.range -= bound
            probs[i] = p - (p >> MOVE)
            b = 1
        while self.range < TOP:
            self.range <<= 8
            self.code = ((self.code << 8) | self._next_byte()) & MASK32
        return b

    def bit_fast(self, probs, i):
        """Version 7: like bit, on odds that also count their answers (learn)."""
        state = probs[i]
        bound = (self.range >> PROB_BITS) * (state & PROB_MASK)
        if self.code < bound:
            self.range = bound
            b = 0
        else:
            self.code -= bound
            self.range -= bound
            b = 1
        probs[i] = learn(state, b)
        while self.range < TOP:
            self.range <<= 8
            self.code = ((self.code << 8) | self._next_byte()) & MASK32
        return b

    def direct(self, nbits):
        value = 0
        for _ in range(nbits):
            self.range >>= 1
            b = 0
            if self.code >= self.range:
                self.code -= self.range
                b = 1
            value = (value << 1) | b
            while self.range < TOP:
                self.range <<= 8
                self.code = ((self.code << 8) | self._next_byte()) & MASK32
        return value


class Model:
    """The learned probabilities for one column. `table` is version 7: the name of the block of
    prefill_v7.bin that the odds start from; they then count their answers (learn)."""

    def __init__(self, contexts=CONTEXTS, table=None):
        self.fast = table is not None
        self.exact = [PROB_INIT] * contexts
        self.negative = [PROB_INIT] * (contexts * 3)
        self.more_digits = [[PROB_INIT] * MAX_DIGITS for _ in range(contexts)]
        # one small binary tree of learned odds per digit count
        self.digits = [[PROB_INIT] * (2 << min(max(n - 1, 0), LEARNED_DIGITS)) for n in range(MAX_DIGITS)]
        if table is not None:
            self._prefill(contexts, table)

    def _prefill(self, contexts, table):
        """What the table leaves out (TABLE_DIGITS binary digits and more) starts at 50%, having seen nothing."""
        assert TABLES[table] == contexts
        pos = _table_offset(table)

        def start(count):
            nonlocal pos
            states = [min(max(b * 8, PROB_MIN + 1), PROB_MAX - 1) | (TABLE_SEEN << PROB_BITS) for b in PREFILL[pos : pos + count]]
            pos += count
            return states

        self.exact = start(contexts)
        self.negative = start(contexts * 3)
        for more in self.more_digits:
            more[:TABLE_DIGITS] = start(TABLE_DIGITS)
        for tree in self.digits[:TABLE_DIGITS]:
            tree[:] = start(128)[: len(tree)]  # the file keeps 128 values per tree; small trees use the first ones


# Version 7: the starting odds of every column, learned on other flights (the frequency of each
# answer), one byte per value: the probability of "no", in 1/256. Part of the format.
# One block per name of TABLES, in that order. A block for n contexts is exact[n], negative[n][3],
# more_digits[n][TABLE_DIGITS], then digits[TABLE_DIGITS][128].
PREFILL = (Path(__file__).parent / "prefill_v7.bin").read_bytes()
LINKS = 4  # size of the leader's error on the same fix: 0, 1, 2-3, 4+
CLIMBS = 5  # the last change of an altitude: down 2 m or more, down 1 m, level, up 1 m, up 2 m or more
CLIMB_SIGNS = 3  # the direction of the last change of the altitude: down, level, up
STEPS = 4  # time step before a fix: 1 s or less, 2-3 s, 4-9 s, 10 s and more
STEP_MAX = 60  # time steps longer than this (in seconds) say little about the speed
TABLES = {
    "time": CONTEXTS,
    "lat": CONTEXTS * STEPS * CLIMB_SIGNS,
    "lng": CONTEXTS * STEPS * CLIMB_SIGNS,
    "pressure_alt": CONTEXTS * CLIMBS,
    "gnss_alt": CONTEXTS * LINKS * CLIMBS,
    "tail": CONTEXTS,  # every column of the extension fields
    "positions": CONTEXTS,  # positions of the other lines
}


def _table_len(contexts):
    return contexts * (4 + TABLE_DIGITS) + TABLE_DIGITS * 128


def _table_offset(table):
    offset = 0
    for name, contexts in TABLES.items():
        if name == table:
            return offset
        offset += _table_len(contexts)
    raise KeyError(table)


assert len(PREFILL) == sum(map(_table_len, TABLES.values()))


def _context(e1, e2):
    return min((abs(e1) + abs(e2)).bit_length(), CONTEXTS - 1)


def _sign(e1):
    return 0 if e1 < 0 else 1 if e1 == 0 else 2


def _write_error(enc, m, e, ctx, e1):
    bit = enc.bit_fast if m.fast else enc.bit
    bit(m.exact, ctx, e != 0)
    if e == 0:
        return
    bit(m.negative, ctx * 3 + _sign(e1), e < 0)

    magnitude = abs(e)
    n = magnitude.bit_length()
    if n >= MAX_DIGITS:
        raise ValueError(f"number too large: {e}")
    more = m.more_digits[ctx]
    for i in range(n - 1):
        bit(more, i, 1)
    bit(more, n - 1, 0)

    # The first digit is always 1; send the n-1 digits after it.
    learned = min(n - 1, LEARNED_DIGITS)
    tree = m.digits[n]
    node = 1
    for k in range(n - 2, n - 2 - learned, -1):
        b = (magnitude >> k) & 1
        bit(tree, node, b)
        node = node * 2 + b
    rest = n - 1 - learned
    if rest:
        enc.direct(magnitude & ((1 << rest) - 1), rest)


def _read_error(dec, m, ctx, e1):
    bit = dec.bit_fast if m.fast else dec.bit
    if not bit(m.exact, ctx):
        return 0
    negative = bit(m.negative, ctx * 3 + _sign(e1))

    more = m.more_digits[ctx]
    n = 1
    while bit(more, n - 1):
        n += 1
        if n >= MAX_DIGITS:
            raise ValueError("corrupt stream")

    learned = min(n - 1, LEARNED_DIGITS)
    tree = m.digits[n]
    node = 1
    for _ in range(learned):
        node = node * 2 + bit(tree, node)
    magnitude = node  # the leading 1 plus the learned digits
    rest = n - 1 - learned
    if rest:
        magnitude = (magnitude << rest) | dec.direct(rest)
    return -magnitude if negative else magnitude


def write_column(enc, values, slope, table=None):
    """slope=True guesses "same change as last time"; False guesses "same value as last time".
    `table` is version 7: the odds start from that block of the table."""
    m = Model(table=table)
    prev = prev_change = 0
    e1 = e2 = 0
    for v in values:
        e = v - prev - (prev_change if slope else 0)
        _write_error(enc, m, e, _context(e1, e2), e1)
        e2, e1 = e1, e
        prev_change = v - prev
        prev = v


def read_column(dec, count, slope, table=None):
    m = Model(table=table)
    values = []
    prev = prev_change = 0
    e1 = e2 = 0
    for _ in range(count):
        e = _read_error(dec, m, _context(e1, e2), e1)
        v = prev + (prev_change if slope else 0) + e
        values.append(v)
        e2, e1 = e1, e
        prev_change = v - prev
        prev = v
    return values


# ---- Version 7 ----

# Cosine of each whole degree of latitude, times 4096 (never below 64, so the poles stay usable).
COS = [
    4096, 4095, 4094, 4090, 4086, 4080, 4074, 4065, 4056, 4046, 4034, 4021, 4006, 3991, 3974, 3956, 3937, 3917, 3896,
    3873, 3849, 3824, 3798, 3770, 3742, 3712, 3681, 3650, 3617, 3582, 3547, 3511, 3474, 3435, 3396, 3355, 3314, 3271,
    3228, 3183, 3138, 3091, 3044, 2996, 2946, 2896, 2845, 2793, 2741, 2687, 2633, 2578, 2522, 2465, 2408, 2349, 2290,
    2231, 2171, 2110, 2048, 1986, 1923, 1860, 1796, 1731, 1666, 1600, 1534, 1468, 1401, 1334, 1266, 1198, 1129, 1060,
    991, 921, 852, 782, 711, 641, 570, 499, 428, 357, 286, 214, 143, 71, 64,
]  # fmt: skip
TURN_MAX_MOVE = 5000  # moves this long (in thousandths of a minute, about 9 km) are jumps, not flying


def _round_div(a, b):
    return (2 * a + b) // (2 * b)


def turn_guess(d1, d2, lat):
    """Guess for the next move (lat, lng) of a glider that keeps its speed and half of its last
    turn: the last move d1, rotated by half the angle between the move before (d2) and d1.
    `lat` is the last latitude: a thousandth of a minute of longitude is shorter away from the equator.

    Whole numbers only, so every implementation gets the same guess. Without two usable moves
    the guess is "same move as last time", as for the other columns."""

    def usable(d):
        return d != (0, 0) and abs(d[0]) < TURN_MAX_MOVE and abs(d[1]) < TURN_MAX_MOVE

    if not usable(d1) or not usable(d2):
        return d1
    c = COS[min(abs(lat) // 60_000, 90)]
    # Moves on a flat map, in 1/4096 of a thousandth of a minute of latitude.
    x1, y1, x2, y2 = d1[1] * c, d1[0] * 4096, d2[1] * c, d2[0] * 4096
    # d1 times the conjugate of d2 points along the turn; adding its length halves the angle.
    lengths = isqrt(x1 * x1 + y1 * y1) * isqrt(x2 * x2 + y2 * y2)
    hx = max(x1 * x2 + y1 * y2 + lengths, 0)  # never negative but for the rounding of the lengths
    hy = y1 * x2 - x1 * y2
    shift = max(max(hx, abs(hy)).bit_length() - 30, 0)
    hx >>= shift
    hy >>= shift
    h = isqrt(hx * hx + hy * hy)
    if h == 0:
        return d1  # a U-turn has no half
    return _round_div(x1 * hy + y1 * hx, h * 4096), _round_div(x1 * hx - y1 * hy, h * c)


def _step_class(step):
    return 0 if step <= 1 else 1 if step <= 3 else 2 if step <= 9 else 3


def _at_same_speed(move, step, last_step):
    """`move` grown or shrunk like the time step, when the two steps are usable and differ."""
    if not 1 <= step <= STEP_MAX or not 1 <= last_step <= STEP_MAX or step == last_step or abs(move) >= 1 << 40:
        return move
    return _round_div(move * step, last_step)


def _link(leader_error):
    return min(abs(leader_error).bit_length(), LINKS - 1)


def _climb(change):
    return min(max(change, -2), 2) + 2


def _slope_errors(values):
    """Errors of the "same change as last time" guess on a column already written or read."""
    prev = prev_change = 0
    for v in values:
        yield v - prev - prev_change
        prev_change = v - prev
        prev = v


def _altitude_model(leader):
    if leader is None:
        return Model(CONTEXTS * CLIMBS, "pressure_alt")
    return Model(CONTEXTS * LINKS * CLIMBS, "gnss_alt")


def _altitude_context(e1, e2, leader_error, prev_change):
    ctx = _context(e1, e2)
    if leader_error is not None:
        ctx = ctx * LINKS + _link(leader_error)
    return ctx * CLIMBS + _climb(prev_change)


def write_altitude(enc, values, leader=None):
    """An altitude column, guessed "same change as last time". The context also has the last
    change of the column: an altitude that is moving is harder to guess. With a `leader` (the
    pressure altitude, for the GNSS one) it also has the size of the leader's error on the same
    fix, so a jump of the leader announces a jump here."""
    m = _altitude_model(leader)
    leader_errors = iter(_slope_errors(leader)) if leader is not None else None
    prev = prev_change = 0
    e1 = e2 = 0
    for v in values:
        e = v - prev - prev_change
        leader_error = next(leader_errors) if leader_errors is not None else None
        _write_error(enc, m, e, _altitude_context(e1, e2, leader_error, prev_change), e1)
        e2, e1 = e1, e
        prev_change = v - prev
        prev = v


def read_altitude(dec, count, leader=None):
    m = _altitude_model(leader)
    leader_errors = iter(_slope_errors(leader)) if leader is not None else None
    values = []
    prev = prev_change = 0
    e1 = e2 = 0
    for _ in range(count):
        leader_error = next(leader_errors) if leader_errors is not None else None
        e = _read_error(dec, m, _altitude_context(e1, e2, leader_error, prev_change), e1)
        v = prev + prev_change + e
        values.append(v)
        e2, e1 = e1, e
        prev_change = v - prev
        prev = v
    return values


class _Track:
    """The last two moves of a track, the errors of the last two guesses on each axis, and the
    altitudes of the last two fixes."""

    def __init__(self):
        self.time = self.last_step = self.lat = self.lng = 0
        self.d1 = self.d2 = (0, 0)
        self.lat_errors = self.lng_errors = (0, 0)
        self.alt = (0, 0)
        self.models = Model(TABLES["lat"], "lat"), Model(TABLES["lng"], "lng")

    def guess(self, time, turn, speed):
        """The guess for the fix at `time`, and the contexts of its two errors."""
        step = time - self.time
        guess = turn_guess(self.d1, self.d2, self.lat) if turn else self.d1
        if speed:
            guess = tuple(_at_same_speed(g, step, self.last_step) for g in guess)
        climb = self.alt[0] - self.alt[1]
        more = _step_class(step) * CLIMB_SIGNS + _sign(climb)
        contexts = tuple(_context(*errors) * STEPS * CLIMB_SIGNS + more for errors in (self.lat_errors, self.lng_errors))
        return guess, contexts

    def step(self, time, lat, lng, alt, d, e):
        self.last_step = time - self.time
        self.time = time
        self.d2, self.d1 = self.d1, d
        self.lat_errors = (e[0], self.lat_errors[0])
        self.lng_errors = (e[1], self.lng_errors[0])
        self.lat, self.lng = lat, lng
        self.alt = (alt, self.alt[0])


def write_track(enc, time, lat, lng, alt, turn, speed):
    """Latitude and longitude together, fix by fix, with the times and the altitudes of the fixes
    (already written). The guess is the last move, turned by half of the last turn if `turn`,
    scaled by the change of time step if `speed`; then each axis codes its own error with its own
    probabilities, the context also having the class of the time step and the direction of the
    last change of `alt`: a glider that climbs is circling."""
    t = _Track()
    for i in range(len(time)):
        d = (lat[i] - t.lat, lng[i] - t.lng)
        guess, contexts = t.guess(time[i], turn, speed)
        e = (d[0] - guess[0], d[1] - guess[1])
        _write_error(enc, t.models[0], e[0], contexts[0], t.lat_errors[0])
        _write_error(enc, t.models[1], e[1], contexts[1], t.lng_errors[0])
        t.step(time[i], lat[i], lng[i], alt[i], d, e)


def read_track(dec, time, alt, turn, speed):
    """One fix per value of `time`: their latitudes and their longitudes."""
    t = _Track()
    lats, lngs = [], []
    for i in range(len(time)):
        guess, contexts = t.guess(time[i], turn, speed)
        e = (
            _read_error(dec, t.models[0], contexts[0], t.lat_errors[0]),
            _read_error(dec, t.models[1], contexts[1], t.lng_errors[0]),
        )
        d = (guess[0] + e[0], guess[1] + e[1])
        lat, lng = t.lat + d[0], t.lng + d[1]
        t.step(time[i], lat, lng, alt[i], d, e)
        lats.append(lat)
        lngs.append(lng)
    return lats, lngs
