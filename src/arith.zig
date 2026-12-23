//! Adaptive arithmetic coding for number columns (the same design as LZMA's range coder).
//!
//! The coder only stores yes/no answers, each with a probability it learns as it goes. A number
//! (the error of a guess) becomes a short series of questions:
//!
//!   1. was the guess exact?
//!   2. was the error negative?
//!   3. how many binary digits does it have?   (one "more digits?" at a time)
//!   4. what are those digits?
//!
//! Each question has its own probabilities, with a separate set per "context": how big the last
//! two errors were, so calm and turbulent stretches of a flight each learn their own odds.
//!
//! Version 7 (research) keeps the questions and changes what the odds know:
//!
//!   - they start from a table learned on other flights (`Table`), not from 50%;
//!   - they move fast on their first answers, then at the usual pace (`learn`);
//!   - the context also has the time step and the way the altitude moves (`writeTrack`,
//!     `writeAltitude`).

const std = @import("std");

const prob_bits = 11;
const prob_one: u16 = 1 << prob_bits;
pub const prob_init: u16 = prob_one / 2;
/// How fast probabilities follow the data: each answer moves them 1/32 of the way.
const move = 5;
const top: u32 = 1 << 24;

/// Version 7 keeps, above the 11 bits of a probability, how many answers it has seen (up to
/// `settled`): a probability moves by 1/(seen + 2) of the way until that is 1/32.
const prob_mask: u16 = prob_one - 1;
const settled: u16 = 30;
/// What the fast moves may reach; the usual pace never leaves this range by itself.
const prob_min: u16 = 31;
const prob_max: u16 = prob_one - 31;
/// A value read from the table starts as if it had seen this many answers.
const table_seen: u16 = 6;

/// Version 7: the odds `state` (probability and answers seen) after the answer `b`.
fn learn(state: u16, b: bool) u16 {
    const p = state & prob_mask;
    const seen = state >> prob_bits;
    if (seen >= settled) return (settled << prob_bits) | (if (b) p - (p >> move) else p + ((prob_one - p) >> move));
    const rate = seen + 2;
    const moved = if (b) p - p / rate else p + (prob_one - p) / rate;
    return ((seen + 1) << prob_bits) | std.math.clamp(moved, prob_min, prob_max);
}

/// Size of the last two errors: 0, 1, 2-3, 4-7, ..., 64+.
const contexts = 8;
const max_digits = 64;
/// Digits after the leading 1 that get learned odds; later ones cost exactly one bit.
const learned_digits = 6;

pub const Encoder = struct {
    low: u64 = 0,
    range: u32 = 0xFFFF_FFFF,
    cache: u8 = 0,
    cache_size: u64 = 1,
    out: std.ArrayList(u8) = .empty,
    gpa: std.mem.Allocator,

    pub fn init(gpa: std.mem.Allocator) Encoder {
        return .{ .gpa = gpa };
    }

    pub fn deinit(e: *Encoder) void {
        e.out.deinit(e.gpa);
    }

    fn shiftLow(e: *Encoder) error{OutOfMemory}!void {
        const low = e.low;
        if (low < 0xFF00_0000 or low > 0xFFFF_FFFF) {
            // The top byte is final (or a carry just made it final): write it and any pending 0xFF bytes.
            const carry: u8 = @intCast(low >> 32);
            var temp = e.cache;
            while (true) {
                try e.out.append(e.gpa, temp +% carry);
                temp = 0xFF;
                e.cache_size -= 1;
                if (e.cache_size == 0) break;
            }
            e.cache = @truncate(low >> 24);
        }
        e.cache_size += 1;
        e.low = (low & 0x00FF_FFFF) << 8;
    }

    fn normalize(e: *Encoder) error{OutOfMemory}!void {
        while (e.range < top) {
            e.range <<= 8;
            try e.shiftLow();
        }
    }

    /// Stores one yes/no answer using (then updating) the probability `p`.
    pub fn bit(e: *Encoder, p: *u16, b: bool) error{OutOfMemory}!void {
        const bound = (e.range >> prob_bits) * p.*;
        if (b) {
            e.low += bound;
            e.range -= bound;
            p.* -= p.* >> move;
        } else {
            e.range = bound;
            p.* += (prob_one - p.*) >> move;
        }
        try e.normalize();
    }

    /// Version 7: like `bit`, on odds that also count their answers (`learn`).
    pub fn bitFast(e: *Encoder, state: *u16, b: bool) error{OutOfMemory}!void {
        const bound = (e.range >> prob_bits) * (state.* & prob_mask);
        if (b) {
            e.low += bound;
            e.range -= bound;
        } else {
            e.range = bound;
        }
        state.* = learn(state.*, b);
        try e.normalize();
    }

    inline fn answer(e: *Encoder, p: *u16, b: bool, comptime fast: bool) error{OutOfMemory}!void {
        return if (fast) e.bitFast(p, b) else e.bit(p, b);
    }

    /// Stores bits that are as likely 0 as 1: exactly one bit each.
    pub fn direct(e: *Encoder, value: u64, nbits: u6) error{OutOfMemory}!void {
        var k: u6 = nbits;
        while (k > 0) {
            k -= 1;
            e.range >>= 1;
            if ((value >> k) & 1 != 0) e.low += e.range;
            try e.normalize();
        }
    }

    /// Flushes the pending bytes. The encoder must not be used afterwards.
    pub fn finish(e: *Encoder) error{OutOfMemory}![]const u8 {
        for (0..5) |_| try e.shiftLow();
        return e.out.items;
    }
};

pub const Decoder = struct {
    data: []const u8,
    pos: usize,
    range: u32 = 0xFFFF_FFFF,
    code: u64,

    pub fn init(data: []const u8, pos: usize) Decoder {
        var d: Decoder = .{ .data = data, .pos = pos, .code = 0 };
        for (0..5) |_| d.code = (d.code << 8) | d.nextByte();
        return d;
    }

    /// Past the end the stream reads as zeros, like the encoder's implicit padding.
    fn nextByte(d: *Decoder) u8 {
        const b = if (d.pos < d.data.len) d.data[d.pos] else 0;
        d.pos += 1;
        return b;
    }

    fn normalize(d: *Decoder) void {
        while (d.range < top) {
            d.range <<= 8;
            d.code = ((d.code << 8) | d.nextByte()) & 0xFFFF_FFFF;
        }
    }

    pub fn bit(d: *Decoder, p: *u16) bool {
        const bound = (d.range >> prob_bits) * p.*;
        const b = d.code >= bound;
        if (b) {
            d.code -= bound;
            d.range -= bound;
            p.* -= p.* >> move;
        } else {
            d.range = bound;
            p.* += (prob_one - p.*) >> move;
        }
        d.normalize();
        return b;
    }

    /// Version 7: like `bit`, on odds that also count their answers (`learn`).
    pub fn bitFast(d: *Decoder, state: *u16) bool {
        const bound = (d.range >> prob_bits) * (state.* & prob_mask);
        const b = d.code >= bound;
        if (b) {
            d.code -= bound;
            d.range -= bound;
        } else {
            d.range = bound;
        }
        state.* = learn(state.*, b);
        d.normalize();
        return b;
    }

    inline fn answer(d: *Decoder, p: *u16, comptime fast: bool) bool {
        return if (fast) d.bitFast(p) else d.bit(p);
    }

    pub fn direct(d: *Decoder, nbits: u6) u64 {
        var value: u64 = 0;
        for (0..nbits) |_| {
            d.range >>= 1;
            const b = d.code >= d.range;
            if (b) d.code -= d.range;
            value = (value << 1) | @intFromBool(b);
            d.normalize();
        }
        return value;
    }
};

/// The learned probabilities for one column with `n` contexts.
fn Model(comptime n: usize) type {
    return struct {
        exact: [n]u16 = @splat(prob_init),
        /// Also by the sign of the last error.
        negative: [n * 3]u16 = @splat(prob_init),
        more_digits: [n][max_digits]u16 = @splat(@splat(prob_init)),
        /// One small binary tree of learned odds per digit count (only the first 2^(learned+1) nodes are used).
        digits: [max_digits][2 << learned_digits]u16 = @splat(@splat(prob_init)),

        /// Version 7: the odds start from `table`. What the table leaves out (more than
        /// `table_digits` binary digits) starts at 50%, having seen nothing.
        fn prefilled(table: Table) @This() {
            std.debug.assert(n == table.contextCount());
            var m: @This() = .{};
            var bytes: []const u8 = prefill[table.offset()..][0..tableLen(n)];
            for (&m.exact) |*p| p.* = start(&bytes);
            for (&m.negative) |*p| p.* = start(&bytes);
            for (&m.more_digits) |*row| for (row[0..table_digits]) |*p| {
                p.* = start(&bytes);
            };
            for (m.digits[0..table_digits]) |*tree| for (tree) |*p| {
                p.* = start(&bytes);
            };
            return m;
        }

        fn start(bytes: *[]const u8) u16 {
            const b: u16 = bytes.*[0];
            bytes.* = bytes.*[1..];
            return std.math.clamp(b * 8, prob_min + 1, prob_max - 1) | (table_seen << prob_bits);
        }
    };
}

/// Version 7: the starting odds of every column, learned on other flights (the frequency of each
/// answer), one byte per value: the probability of "no", in 1/256. Part of the format.
///
/// One block per `Table`, in that order. A block for `n` contexts is `exact[n]`,
/// `negative[n][3]`, `more_digits[n][table_digits]`, then `digits[table_digits][128]`.
const prefill = @embedFile("prefill");

/// Digit counts that the table covers: errors below 2^24.
const table_digits = 24;

fn tableLen(n: usize) usize {
    return n * (4 + table_digits) + table_digits * (2 << learned_digits);
}

comptime {
    std.debug.assert(prefill.len == Table.positions.offset() + tableLen(Table.positions.contextCount()));
}

/// Version 7: which block of the table a column starts from.
pub const Table = enum {
    time,
    lat,
    lng,
    pressure_alt,
    gnss_alt,
    /// Every column of the extension fields.
    tail,
    /// Positions of the other lines.
    positions,

    pub fn contextCount(t: Table) usize {
        return switch (t) {
            .lat, .lng => contexts * steps * climb_signs,
            .pressure_alt => contexts * climbs,
            .gnss_alt => contexts * links * climbs,
            .time, .tail, .positions => contexts,
        };
    }

    fn offset(t: Table) usize {
        var total: usize = 0;
        for (std.enums.values(Table)) |other| {
            if (other == t) break;
            total += tableLen(other.contextCount());
        }
        return total;
    }
};

fn bitLength(x: u64) u7 {
    return 64 - @as(u7, @clz(x));
}

fn context(e1: i64, e2: i64) usize {
    return @min(bitLength(@abs(e1) +| @abs(e2)), contexts - 1);
}

fn sign(e1: i64) usize {
    return if (e1 < 0) 0 else if (e1 == 0) 1 else 2;
}

/// `m` is a pointer to a `Model`; `fast` says that its odds count their answers (version 7).
fn writeError(enc: *Encoder, m: anytype, comptime fast: bool, e: i64, ctx: usize, e1: i64) error{ OutOfMemory, NumberTooLarge }!void {
    try enc.answer(&m.exact[ctx], e != 0, fast);
    if (e == 0) return;
    try enc.answer(&m.negative[ctx * 3 + sign(e1)], e < 0, fast);

    const magnitude = @abs(e);
    const n = bitLength(magnitude);
    if (n >= max_digits) return error.NumberTooLarge;
    const more = &m.more_digits[ctx];
    for (0..n - 1) |i| try enc.answer(&more[i], true, fast);
    try enc.answer(&more[n - 1], false, fast);

    // The leading digit is always 1: send the n-1 digits after it.
    const learned: u6 = @intCast(@min(n - 1, learned_digits));
    const tree = &m.digits[n];
    var node: usize = 1;
    var k: u6 = @intCast(n - 1);
    for (0..learned) |_| {
        k -= 1;
        const b: u1 = @truncate(magnitude >> k);
        try enc.answer(&tree[node], b != 0, fast);
        node = node * 2 + b;
    }
    const rest: u6 = @intCast(n - 1 - learned);
    if (rest > 0) try enc.direct(magnitude & ((@as(u64, 1) << rest) - 1), rest);
}

fn readError(dec: *Decoder, m: anytype, comptime fast: bool, ctx: usize, e1: i64) error{Corrupt}!i64 {
    if (!dec.answer(&m.exact[ctx], fast)) return 0;
    const negative = dec.answer(&m.negative[ctx * 3 + sign(e1)], fast);

    const more = &m.more_digits[ctx];
    var n: usize = 1;
    while (dec.answer(&more[n - 1], fast)) {
        n += 1;
        if (n >= max_digits) return error.Corrupt;
    }

    const learned = @min(n - 1, learned_digits);
    const tree = &m.digits[n];
    var node: usize = 1;
    for (0..learned) |_| node = node * 2 + @intFromBool(dec.answer(&tree[node], fast));
    var magnitude: u64 = node; // the leading 1 plus the learned digits
    const rest: u6 = @intCast(n - 1 - learned);
    if (rest > 0) magnitude = (magnitude << rest) | dec.direct(rest);
    const signed: i64 = @intCast(magnitude); // n <= 63 digits always fits
    return if (negative) -signed else signed;
}

/// `slope` guesses "same change as last time"; otherwise the guess is "same value as last time".
pub fn writeColumn(enc: *Encoder, values: []const i64, slope: bool) error{ OutOfMemory, NumberTooLarge }!void {
    return writePlain(enc, values, slope, null);
}

/// Like `writeColumn`; with a `table` (version 7) the odds start from it.
pub fn writePlain(enc: *Encoder, values: []const i64, slope: bool, table: ?Table) error{ OutOfMemory, NumberTooLarge }!void {
    const m = try enc.gpa.create(Model(contexts));
    defer enc.gpa.destroy(m);
    if (table) |t| {
        m.* = .prefilled(t);
        return writeValues(enc, m, true, values, slope);
    }
    m.* = .{};
    return writeValues(enc, m, false, values, slope);
}

fn writeValues(enc: *Encoder, m: *Model(contexts), comptime fast: bool, values: []const i64, slope: bool) error{ OutOfMemory, NumberTooLarge }!void {
    var prev: i64 = 0;
    var prev_change: i64 = 0;
    var e1: i64 = 0;
    var e2: i64 = 0;
    for (values) |v| {
        const change = std.math.sub(i64, v, prev) catch return error.NumberTooLarge;
        const e = std.math.sub(i64, change, if (slope) prev_change else 0) catch return error.NumberTooLarge;
        try writeError(enc, m, fast, e, context(e1, e2), e1);
        e2 = e1;
        e1 = e;
        prev_change = change;
        prev = v;
    }
}

pub fn readColumn(gpa: std.mem.Allocator, dec: *Decoder, count: usize, slope: bool) error{ OutOfMemory, Corrupt }![]i64 {
    return readPlain(gpa, dec, count, slope, null);
}

/// Like `readColumn`; with a `table` (version 7) the odds start from it.
pub fn readPlain(gpa: std.mem.Allocator, dec: *Decoder, count: usize, slope: bool, table: ?Table) error{ OutOfMemory, Corrupt }![]i64 {
    const m = try gpa.create(Model(contexts));
    defer gpa.destroy(m);
    const values = try gpa.alloc(i64, count);
    errdefer gpa.free(values);
    if (table) |t| {
        m.* = .prefilled(t);
        try readValues(dec, m, true, values, slope);
    } else {
        m.* = .{};
        try readValues(dec, m, false, values, slope);
    }
    return values;
}

fn readValues(dec: *Decoder, m: *Model(contexts), comptime fast: bool, values: []i64, slope: bool) error{Corrupt}!void {
    var prev: i64 = 0;
    var prev_change: i64 = 0;
    var e1: i64 = 0;
    var e2: i64 = 0;
    for (values) |*v| {
        const e = try readError(dec, m, fast, context(e1, e2), e1);
        const guess = std.math.add(i64, prev, if (slope) prev_change else 0) catch return error.Corrupt;
        v.* = std.math.add(i64, guess, e) catch return error.Corrupt;
        e2 = e1;
        e1 = e;
        prev_change = std.math.sub(i64, v.*, prev) catch return error.Corrupt;
        prev = v.*;
    }
}

// ---- Version 7 ----

/// Cosine of each whole degree of latitude, times 4096 (never below 64, so the poles stay usable).
const cos = [91]i64{
    4096, 4095, 4094, 4090, 4086, 4080, 4074, 4065, 4056, 4046, 4034, 4021, 4006, 3991, 3974, 3956, 3937, 3917, 3896,
    3873, 3849, 3824, 3798, 3770, 3742, 3712, 3681, 3650, 3617, 3582, 3547, 3511, 3474, 3435, 3396, 3355, 3314, 3271,
    3228, 3183, 3138, 3091, 3044, 2996, 2946, 2896, 2845, 2793, 2741, 2687, 2633, 2578, 2522, 2465, 2408, 2349, 2290,
    2231, 2171, 2110, 2048, 1986, 1923, 1860, 1796, 1731, 1666, 1600, 1534, 1468, 1401, 1334, 1266, 1198, 1129, 1060,
    991,  921,  852,  782,  711,  641,  570,  499,  428,  357,  286,  214,  143,  71,   64,
};
/// Moves this long (in thousandths of a minute, about 9 km) are jumps, not flying.
const turn_max_move = 5000;

/// A move: change of latitude, change of longitude.
pub const Move = struct { lat: i64 = 0, lng: i64 = 0 };

fn roundDiv(a: i64, b: i64) i64 {
    return @divFloor(2 * a + b, 2 * b);
}

fn usable(d: Move) bool {
    return (d.lat != 0 or d.lng != 0) and @abs(d.lat) < turn_max_move and @abs(d.lng) < turn_max_move;
}

/// Guess for the next move of a glider that keeps its speed and half of its last turn: the last
/// move `d1`, rotated by half the angle between the move before (`d2`) and `d1`. `lat` is the
/// last latitude: a thousandth of a minute of longitude is shorter away from the equator.
///
/// Whole numbers only, so every implementation gets the same guess. Without two usable moves the
/// guess is "same move as last time", as for the other columns.
pub fn turnGuess(d1: Move, d2: Move, lat: i64) Move {
    if (!usable(d1) or !usable(d2)) return d1;
    const c = cos[@intCast(@min(@abs(lat) / 60_000, 90))];
    // Moves on a flat map, in 1/4096 of a thousandth of a minute of latitude: below 2^25.
    const x1 = d1.lng * c;
    const y1 = d1.lat * 4096;
    const x2 = d2.lng * c;
    const y2 = d2.lat * 4096;
    // d1 times the conjugate of d2 points along the turn; adding its length halves the angle.
    const length1: i64 = std.math.sqrt(@as(u64, @intCast(x1 * x1 + y1 * y1)));
    const length2: i64 = std.math.sqrt(@as(u64, @intCast(x2 * x2 + y2 * y2)));
    // Never negative but for the rounding of the lengths.
    var hx: i64 = @max(x1 * x2 + y1 * y2 + length1 * length2, 0);
    var hy: i64 = y1 * x2 - x1 * y2;
    const shift: u6 = @intCast(bitLength(@max(@abs(hx), @abs(hy))) -| 30);
    hx >>= shift;
    hy >>= shift;
    const h: i64 = std.math.sqrt(@as(u64, @intCast(hx * hx + hy * hy)));
    if (h == 0) return d1; // a U-turn has no half
    return .{ .lat = roundDiv(x1 * hy + y1 * hx, h * 4096), .lng = roundDiv(x1 * hx - y1 * hy, h * c) };
}

/// Size of the leader's error on the same fix: 0, 1, 2-3, 4+.
const links = 4;

fn link(leader_error: i64) usize {
    return @min(bitLength(@abs(leader_error)), links - 1);
}

/// The last change of an altitude: down 2 m or more, down 1 m, level, up 1 m, up 2 m or more.
const climbs = 5;

fn climb(change: i64) usize {
    return @intCast(std.math.clamp(change, -2, 2) + 2);
}

/// The direction of the last change of the altitude: down, level, up.
const climb_signs = 3;

/// Errors of the "same change as last time" guess on a column already written or read.
const SlopeErrors = struct {
    values: []const i64,
    prev: i64 = 0,
    prev_change: i64 = 0,

    fn next(s: *SlopeErrors) i64 {
        if (s.values.len == 0) return 0;
        const v = s.values[0];
        s.values = s.values[1..];
        const change = v -% s.prev;
        const e = change -% s.prev_change;
        s.prev_change = change;
        s.prev = v;
        return e;
    }
};

/// Version 7. An altitude column, guessed "same change as last time". The context also has the
/// last change of the column (`climb`): an altitude that is moving is harder to guess. With a
/// `leader` (the pressure altitude, for the GNSS one) it also has the size of the leader's error
/// on the same fix, so a jump of the leader announces a jump here.
pub fn writeAltitude(enc: *Encoder, values: []const i64, leader: ?[]const i64) error{ OutOfMemory, NumberTooLarge }!void {
    return if (leader == null)
        writeClimbing(contexts * climbs, .pressure_alt, enc, values, null)
    else
        writeClimbing(contexts * links * climbs, .gnss_alt, enc, values, leader);
}

fn writeClimbing(comptime n: usize, comptime table: Table, enc: *Encoder, values: []const i64, leader: ?[]const i64) error{ OutOfMemory, NumberTooLarge }!void {
    const m = try enc.gpa.create(Model(n));
    defer enc.gpa.destroy(m);
    m.* = .prefilled(table);
    var leader_errors: SlopeErrors = .{ .values = leader orelse &.{} };
    var prev: i64 = 0;
    var prev_change: i64 = 0;
    var e1: i64 = 0;
    var e2: i64 = 0;
    for (values) |v| {
        const change = std.math.sub(i64, v, prev) catch return error.NumberTooLarge;
        const e = std.math.sub(i64, change, prev_change) catch return error.NumberTooLarge;
        var ctx = context(e1, e2);
        if (leader != null) ctx = ctx * links + link(leader_errors.next());
        try writeError(enc, m, true, e, ctx * climbs + climb(prev_change), e1);
        e2 = e1;
        e1 = e;
        prev_change = change;
        prev = v;
    }
}

/// Reads `count` values written by `writeAltitude` with the same `leader`.
pub fn readAltitude(gpa: std.mem.Allocator, dec: *Decoder, count: usize, leader: ?[]const i64) error{ OutOfMemory, Corrupt }![]i64 {
    return if (leader == null)
        readClimbing(contexts * climbs, .pressure_alt, gpa, dec, count, null)
    else
        readClimbing(contexts * links * climbs, .gnss_alt, gpa, dec, count, leader);
}

fn readClimbing(comptime n: usize, comptime table: Table, gpa: std.mem.Allocator, dec: *Decoder, count: usize, leader: ?[]const i64) error{ OutOfMemory, Corrupt }![]i64 {
    const m = try gpa.create(Model(n));
    defer gpa.destroy(m);
    m.* = .prefilled(table);
    const values = try gpa.alloc(i64, count);
    errdefer gpa.free(values);
    var leader_errors: SlopeErrors = .{ .values = leader orelse &.{} };
    var prev: i64 = 0;
    var prev_change: i64 = 0;
    var e1: i64 = 0;
    var e2: i64 = 0;
    for (values) |*v| {
        var ctx = context(e1, e2);
        if (leader != null) ctx = ctx * links + link(leader_errors.next());
        const e = try readError(dec, m, true, ctx * climbs + climb(prev_change), e1);
        const guess = std.math.add(i64, prev, prev_change) catch return error.Corrupt;
        v.* = std.math.add(i64, guess, e) catch return error.Corrupt;
        e2 = e1;
        e1 = e;
        prev_change = std.math.sub(i64, v.*, prev) catch return error.Corrupt;
        prev = v.*;
    }
    return values;
}

/// How to guess the next move of a track.
pub const TrackGuess = struct {
    /// Half of the last turn (`turnGuess`), not "same move as last time".
    turn: bool,
    /// Same speed, not same move: the guess times (this time step / last time step).
    speed: bool,
};

/// Time steps longer than this (in seconds) say little about the speed.
const step_max = 60;
/// Time step before a fix: 1 s or less, 2-3 s, 4-9 s, 10 s and more.
const steps = 4;

fn stepClass(step: i64) usize {
    return if (step <= 1) 0 else if (step <= 3) 1 else if (step <= 9) 2 else 3;
}

/// `d` grown or shrunk like the time step, when the two steps are usable and differ.
fn atSameSpeed(d: i64, step: i64, last_step: i64) i64 {
    if (step < 1 or step > step_max or last_step < 1 or last_step > step_max or step == last_step or @abs(d) >= 1 << 40) return d;
    return roundDiv(d * step, last_step);
}

const track_contexts = contexts * steps * climb_signs;

/// The last two moves of a track, the errors of the last two guesses on each axis, and the
/// altitudes of the last two fixes.
const Track = struct {
    time: i64 = 0,
    last_step: i64 = 0,
    lat: i64 = 0,
    lng: i64 = 0,
    d1: Move = .{},
    d2: Move = .{},
    lat_errors: [2]i64 = .{ 0, 0 },
    lng_errors: [2]i64 = .{ 0, 0 },
    alt: [2]i64 = .{ 0, 0 },

    /// The guess for the fix at `time`.
    fn guess(t: *const Track, time: i64, how: TrackGuess) Move {
        const gap = time -% t.time;
        var g = if (how.turn) turnGuess(t.d1, t.d2, t.lat) else t.d1;
        if (how.speed) g = .{ .lat = atSameSpeed(g.lat, gap, t.last_step), .lng = atSameSpeed(g.lng, gap, t.last_step) };
        return g;
    }

    /// Size of the last two errors, class of the time step, direction of the last altitude change.
    fn contextOf(t: *const Track, time: i64, errors: [2]i64) usize {
        return (context(errors[0], errors[1]) * steps + stepClass(time -% t.time)) * climb_signs + sign(t.alt[0] -% t.alt[1]);
    }

    fn advance(t: *Track, time: i64, lat: i64, lng: i64, alt: i64, d: Move, e: Move) void {
        t.last_step = time -% t.time;
        t.time = time;
        t.d2 = t.d1;
        t.d1 = d;
        // Element by element: an array literal would overwrite [0] before reading it.
        t.lat_errors[1] = t.lat_errors[0];
        t.lat_errors[0] = e.lat;
        t.lng_errors[1] = t.lng_errors[0];
        t.lng_errors[0] = e.lng;
        t.lat = lat;
        t.lng = lng;
        t.alt[1] = t.alt[0];
        t.alt[0] = alt;
    }
};

/// Version 7. Latitude and longitude together, fix by fix, with the times and the altitudes of the
/// fixes (already written). The guess is chosen by `how`; then each axis codes its own error with
/// its own probabilities, as `writeColumn` does, the context also having the class of the time
/// step and the direction of the last change of `alt`: a glider that climbs is circling.
pub fn writeTrack(enc: *Encoder, time: []const i64, lat: []const i64, lng: []const i64, alt: []const i64, how: TrackGuess) error{ OutOfMemory, NumberTooLarge }!void {
    const models = try enc.gpa.create([2]Model(track_contexts));
    defer enc.gpa.destroy(models);
    models[0] = .prefilled(.lat);
    models[1] = .prefilled(.lng);
    var t: Track = .{};
    for (time, lat, lng, alt) |now, a, o, z| {
        const d: Move = .{
            .lat = std.math.sub(i64, a, t.lat) catch return error.NumberTooLarge,
            .lng = std.math.sub(i64, o, t.lng) catch return error.NumberTooLarge,
        };
        const g = t.guess(now, how);
        const e: Move = .{
            .lat = std.math.sub(i64, d.lat, g.lat) catch return error.NumberTooLarge,
            .lng = std.math.sub(i64, d.lng, g.lng) catch return error.NumberTooLarge,
        };
        try writeError(enc, &models[0], true, e.lat, t.contextOf(now, t.lat_errors), t.lat_errors[0]);
        try writeError(enc, &models[1], true, e.lng, t.contextOf(now, t.lng_errors), t.lng_errors[0]);
        t.advance(now, a, o, z, d, e);
    }
}

/// Reads one fix per value of `time`: their latitudes and their longitudes.
pub fn readTrack(gpa: std.mem.Allocator, dec: *Decoder, time: []const i64, alt: []const i64, how: TrackGuess) error{ OutOfMemory, Corrupt }!struct { []i64, []i64 } {
    const models = try gpa.create([2]Model(track_contexts));
    defer gpa.destroy(models);
    models[0] = .prefilled(.lat);
    models[1] = .prefilled(.lng);
    const lat = try gpa.alloc(i64, time.len);
    errdefer gpa.free(lat);
    const lng = try gpa.alloc(i64, time.len);
    errdefer gpa.free(lng);
    var t: Track = .{};
    for (time, alt, lat, lng) |now, z, *a, *o| {
        const g = t.guess(now, how);
        const e: Move = .{
            .lat = try readError(dec, &models[0], true, t.contextOf(now, t.lat_errors), t.lat_errors[0]),
            .lng = try readError(dec, &models[1], true, t.contextOf(now, t.lng_errors), t.lng_errors[0]),
        };
        const d: Move = .{
            .lat = std.math.add(i64, g.lat, e.lat) catch return error.Corrupt,
            .lng = std.math.add(i64, g.lng, e.lng) catch return error.Corrupt,
        };
        a.* = std.math.add(i64, t.lat, d.lat) catch return error.Corrupt;
        o.* = std.math.add(i64, t.lng, d.lng) catch return error.Corrupt;
        t.advance(now, a.*, o.*, z, d, e);
    }
    return .{ lat, lng };
}

const testing = std.testing;

test "columns round trip" {
    const gpa = testing.allocator;
    var big: [3000]i64 = undefined;
    for (&big, 0..) |*v, i| v.* = @as(i64, @intCast((i * 7919) % 1000)) - 500;
    const cases = [_][]const i64{
        &.{},
        &.{0},
        &(.{5} ** 200),
        &.{ 2_749_164, 2_749_168, 2_749_171, -5_000_000, 0, 3, 1 << 40, -(1 << 40) },
        &big,
    };

    var enc: Encoder = .init(gpa);
    defer enc.deinit();
    for (cases) |values| {
        try writeColumn(&enc, values, true);
        try writeColumn(&enc, values, false);
    }
    try enc.direct(0b1011, 4); // a marker right after, to check the decoder stays in step
    const data = try enc.finish();

    var dec: Decoder = .init(data, 0);
    for (cases) |values| {
        for ([_]bool{ true, false }) |slope| {
            const got = try readColumn(gpa, &dec, values.len, slope);
            defer gpa.free(got);
            try testing.expectEqualSlices(i64, values, got);
        }
    }
    try testing.expectEqual(0b1011, dec.direct(4));
}

test "carry heavy stream" {
    // Answers that go against the learned odds push carries through runs of 0xFF bytes.
    const gpa = testing.allocator;
    const n = 53_000;
    const answers = try gpa.alloc(bool, n);
    defer gpa.free(answers);
    for (answers, 0..) |*a, i| a.* = if (i < 50_000) ((i * 2654435761) >> 7) % 97 == 0 else true;

    var enc: Encoder = .init(gpa);
    defer enc.deinit();
    var p = prob_init;
    for (answers) |a| try enc.bit(&p, a);
    var dec: Decoder = .init(try enc.finish(), 0);
    p = prob_init;
    for (answers) |a| try testing.expectEqual(a, dec.bit(&p));
}

test "exact guesses are nearly free" {
    const gpa = testing.allocator;
    var values: [10_000]i64 = undefined;
    for (&values, 0..) |*v, i| v.* = @intCast(i * 3);
    var enc: Encoder = .init(gpa);
    defer enc.deinit();
    try writeColumn(&enc, &values, true);
    try testing.expect((try enc.finish()).len < 100);
}

test "too large numbers are refused" {
    var enc: Encoder = .init(testing.allocator);
    defer enc.deinit();
    // The second error is minInt(i64): 64 binary digits.
    try testing.expectError(error.NumberTooLarge, writeColumn(&enc, &.{ std.math.maxInt(i64), -1 }, false));
}

test "version 7: tracks, altitudes and prefilled columns round trip" {
    const gpa = testing.allocator;
    const n = 3000;
    var lat: [n]i64 = undefined;
    var lng: [n]i64 = undefined;
    var alt: [n]i64 = undefined;
    var time: [n]i64 = undefined;
    var clock: i64 = 40_000;
    for (0..n) |k| {
        const i: i64 = @intCast(k);
        lat[k] = 2_700_000 + i * 3 + @mod(i * 7919, 23);
        lng[k] = -360_000 + i * 2 - @mod(i * 104_729, 31);
        // Climbs, glides and level stretches.
        alt[k] = 1200 + (@mod(@divFloor(i, 150), 3) - 1) * @mod(i, 150) * 2 + @mod(i * 31, 3);
        // Steps of 1 to 5 s, some long gaps, some fixes going back in time.
        clock += if (@mod(i, 97) == 0) 300 else if (@mod(i, 211) == 0) -3 else 1 + @mod(i * 31, 5);
        time[k] = clock;
    }
    const max = std.math.maxInt(i64);
    const jumps = [_]i64{ 0, max / 4, -(max / 4), 5, 5, 5, 1 << 40, 0, -7 };
    const odd_times = [_]i64{ std.math.minInt(i64), max, 0, 1, 3, 3, -(1 << 50), 7, 9 };
    const guesses = [_]TrackGuess{
        .{ .turn = false, .speed = false },
        .{ .turn = true, .speed = false },
        .{ .turn = false, .speed = true },
        .{ .turn = true, .speed = true },
    };
    const tables = [_]Table{ .time, .tail, .positions };

    var enc: Encoder = .init(gpa);
    defer enc.deinit();
    for (guesses) |how| {
        try writeTrack(&enc, &time, &lat, &lng, &alt, how);
        try writeTrack(&enc, &odd_times, &jumps, &jumps, &jumps, how);
        try writeTrack(&enc, &.{}, &.{}, &.{}, &.{}, how);
    }
    try writeAltitude(&enc, &alt, null);
    try writeAltitude(&enc, &jumps, null);
    try writeAltitude(&enc, &alt, &lat);
    try writeAltitude(&enc, &jumps, &jumps);
    for (tables) |table| try writePlain(&enc, &alt, table == .time, table);
    try enc.direct(0b1011, 4);
    const data = try enc.finish();

    var dec: Decoder = .init(data, 0);
    for (guesses) |how| {
        const a, const o = try readTrack(gpa, &dec, &time, &alt, how);
        defer gpa.free(a);
        defer gpa.free(o);
        try testing.expectEqualSlices(i64, &lat, a);
        try testing.expectEqualSlices(i64, &lng, o);
        const ja, const jo = try readTrack(gpa, &dec, &odd_times, &jumps, how);
        defer gpa.free(ja);
        defer gpa.free(jo);
        try testing.expectEqualSlices(i64, &jumps, ja);
        try testing.expectEqualSlices(i64, &jumps, jo);
        const ea, const eo = try readTrack(gpa, &dec, &.{}, &.{}, how);
        try testing.expectEqual(0, ea.len + eo.len);
    }
    const leaders = [_]?[]const i64{ null, null, &lat, &jumps };
    const columns = [_][]const i64{ &alt, &jumps, &alt, &jumps };
    for (leaders, columns) |leader, column| {
        const got = try readAltitude(gpa, &dec, column.len, leader);
        defer gpa.free(got);
        try testing.expectEqualSlices(i64, column, got);
    }
    for (tables) |table| {
        const got = try readPlain(gpa, &dec, alt.len, table == .time, table);
        defer gpa.free(got);
        try testing.expectEqualSlices(i64, &alt, got);
    }
    try testing.expectEqual(0b1011, dec.direct(4));
}

test "version 7: the turn guess is the same in every implementation" {
    const g = turnGuess;
    try testing.expectEqual(Move{ .lat = 7, .lng = -3 }, g(.{ .lat = 7, .lng = -3 }, .{ .lat = 7, .lng = -3 }, 2_700_000));
    try testing.expectEqual(Move{ .lat = 7, .lng = -3 }, g(.{ .lat = 7, .lng = -3 }, .{}, 2_700_000));
    try testing.expectEqual(Move{ .lat = 7, .lng = -3 }, g(.{ .lat = 7, .lng = -3 }, .{ .lat = -7, .lng = 3 }, 0)); // U-turn
    try testing.expectEqual(Move{ .lat = 6000, .lng = 1 }, g(.{ .lat = 6000, .lng = 1 }, .{ .lat = 5, .lng = 5 }, 0));
    try testing.expectEqual(Move{ .lat = 4999, .lng = -4999 }, g(.{ .lat = 4999, .lng = -4999 }, .{ .lat = -4999, .lng = 4999 }, std.math.minInt(i64)));
    // The same values as the Python and Rust tests.
    try testing.expectEqual(Move{ .lat = 26, .lng = 45 }, g(.{ .lat = 30, .lng = 40 }, .{ .lat = 40, .lng = 30 }, 2_700_000));
    try testing.expectEqual(Move{ .lat = -1, .lng = 14 }, g(.{ .lat = -12, .lng = 5 }, .{ .lat = 3, .lng = -9 }, -1_200_000));
    // The largest moves, at every latitude, must not overflow.
    var lat: i64 = 0;
    while (lat <= 5_400_000) : (lat += 60_000) {
        for ([_]Move{ .{ .lat = 4999, .lng = 4999 }, .{ .lat = -4999, .lng = 1 }, .{ .lat = 1, .lng = -4999 }, .{ .lat = 4999, .lng = -4998 } }) |d2| {
            _ = g(.{ .lat = 4999, .lng = 4999 }, d2, lat);
            _ = g(.{ .lat = -4999, .lng = 4999 }, d2, -lat);
        }
    }
}

test "version 7: same speed follows the time step" {
    try testing.expectEqual(20, atSameSpeed(10, 2, 1));
    try testing.expectEqual(3, atSameSpeed(10, 1, 3));
    try testing.expectEqual(-2, atSameSpeed(-10, 1, 4)); // -2.5 rounds up
    try testing.expectEqual(10, atSameSpeed(10, 3, 3));
    try testing.expectEqual(10, atSameSpeed(10, 0, 1));
    try testing.expectEqual(10, atSameSpeed(10, -2, 1));
    try testing.expectEqual(10, atSameSpeed(10, 61, 1));
    try testing.expectEqual(1 << 40, atSameSpeed(1 << 40, 2, 1));
}

test "version 7: odds learn fast, then at the usual pace" {
    // From 50% and nothing seen: 1/2 of the way, then 1/3, 1/4...
    var state = learn(prob_init, false);
    try testing.expectEqual(1536, state & prob_mask);
    try testing.expectEqual(1, state >> prob_bits);
    state = learn(state, true);
    try testing.expectEqual(1024, state & prob_mask);
    try testing.expectEqual(2, state >> prob_bits);
    for (0..100) |_| state = learn(state, false);
    try testing.expectEqual(prob_max, state & prob_mask);
    try testing.expectEqual(settled, state >> prob_bits);
    for (0..200) |_| state = learn(state, true);
    try testing.expectEqual(prob_min, state & prob_mask);
}

test "version 7: too large numbers are refused" {
    var enc: Encoder = .init(testing.allocator);
    defer enc.deinit();
    const max = std.math.maxInt(i64);
    const how: TrackGuess = .{ .turn = true, .speed = true };
    try testing.expectError(error.NumberTooLarge, writeTrack(&enc, &.{ 0, 1 }, &.{ max, -1 }, &.{ 0, 0 }, &.{ 0, 0 }, how));
    try testing.expectError(error.NumberTooLarge, writeAltitude(&enc, &.{ max, -1 }, null));
    try testing.expectError(error.NumberTooLarge, writeAltitude(&enc, &.{ max, -1 }, &.{ 0, 0 }));
}
