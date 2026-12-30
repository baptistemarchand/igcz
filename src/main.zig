const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;

const igcz = @import("igcz");

const usage =
    \\usage:
    \\  igcz encode <in.igc> <out.igcz>
    \\  igcz decode <in.igcz> <out.igc>
    \\                                   for both, `-` reads the standard input or writes the standard output
    \\  igcz decode <folder> <out folder>
    \\                                   same tree with every .igcz decoded to .igc, other files copied
    \\  igcz check <file or folder>...   round trip every file (.igc, or .gz holding an .igc),
    \\                                   then print sizes and speed
    \\
;

pub fn main(init: std.process.Init) !u8 {
    const gpa = init.gpa;
    const io = init.io;
    const args = try init.minimal.args.toSlice(init.arena.allocator());
    const cwd = std.Io.Dir.cwd();

    if (args.len == 4 and std.mem.eql(u8, args[1], "decode") and !isDash(args[2]) and isFolder(io, cwd, args[2])) {
        var buf: [256]u8 = undefined;
        // Not `writer`: it writes from offset 0, over what a shared log file already holds.
        var stderr = Io.File.stderr().writerStreaming(io, &buf);
        const w = &stderr.interface;
        const totals = decodeFolder(gpa, io, cwd, args[2], args[3], w) catch |err| {
            std.debug.print("ERROR {s} to {s}: {t}\n", .{ args[2], args[3], err });
            return 1;
        };
        try w.print("{d} decoded, {d} copied, {d} failed\n", .{ totals.decoded, totals.copied, totals.failed });
        try w.flush();
        return if (totals.failed > 0) 1 else 0;
    }
    if (args.len == 4 and (std.mem.eql(u8, args[1], "encode") or std.mem.eql(u8, args[1], "decode"))) {
        const input = readInput(gpa, io, cwd, args[2]) catch |err| return fail(args[2], err);
        defer gpa.free(input);
        const output = if (args[1][0] == 'e')
            igcz.encode(gpa, input) catch |err| return fail(args[2], err)
        else
            igcz.decode(gpa, input) catch |err| return fail(args[2], err);
        defer gpa.free(output);
        writeOutput(io, cwd, args[3], output) catch |err| return fail(args[3], err);
        return 0;
    }
    if (args.len >= 3 and std.mem.eql(u8, args[1], "check")) {
        var stats: Stats = .{};
        for (args[2..]) |path| {
            const stat = try cwd.statFile(io, path, .{});
            if (stat.kind != .directory) {
                check(gpa, io, cwd, path, &stats);
                continue;
            }
            var dir = try cwd.openDir(io, path, .{ .iterate = true });
            defer dir.close(io);
            var it = dir.iterate();
            while (try it.next(io)) |entry| {
                if (entry.kind == .file) check(gpa, io, dir, entry.name, &stats);
            }
        }
        stats.print();
        return if (stats.failed > 0) 1 else 0;
    }
    std.debug.print("{s}", .{usage});
    return 2;
}

fn fail(path: []const u8, err: anyerror) u8 {
    std.debug.print("ERROR {s}: {t}\n", .{ path, err });
    return 1;
}

/// `-` stands for the standard input or output.
fn isDash(path: []const u8) bool {
    return std.mem.eql(u8, path, "-");
}

fn readInput(gpa: Allocator, io: Io, cwd: Io.Dir, path: []const u8) ![]u8 {
    if (!isDash(path)) return cwd.readFileAlloc(io, path, gpa, .unlimited);
    var buf: [4096]u8 = undefined;
    // Not `reader`: it reads from offset 0, whatever was already read of a redirected file.
    var stdin = Io.File.stdin().readerStreaming(io, &buf);
    return stdin.interface.allocRemaining(gpa, .unlimited) catch |err| switch (err) {
        error.ReadFailed => return stdin.err.?,
        else => |e| return e,
    };
}

fn writeOutput(io: Io, cwd: Io.Dir, path: []const u8, data: []const u8) !void {
    if (!isDash(path)) return cwd.writeFile(io, .{ .sub_path = path, .data = data });
    try Io.File.stdout().writeStreamingAll(io, data);
}

fn isFolder(io: Io, cwd: Io.Dir, path: []const u8) bool {
    const stat = cwd.statFile(io, path, .{}) catch return false; // the caller's read gives the error
    return stat.kind == .directory;
}

const Totals = struct { decoded: usize, copied: usize, failed: usize };

/// Recreates the tree of `in_path` in `out_path` with every .igcz decoded, on all processors.
/// Failures are written to `log` and do not stop the other files.
fn decodeFolder(gpa: Allocator, io: Io, cwd: Io.Dir, in_path: []const u8, out_path: []const u8, log: *Io.Writer) !Totals {
    var arena_state: std.heap.ArenaAllocator = .init(gpa);
    defer arena_state.deinit();
    const arena = arena_state.allocator();

    var in = try cwd.openDir(io, in_path, .{ .iterate = true });
    defer in.close(io);
    try checkSeparate(arena, io, cwd, in, in_path, out_path);
    var out = try cwd.createDirPathOpen(io, out_path, .{});
    defer out.close(io);

    var job: FolderJob = .{ .gpa = gpa, .io = io, .in = in, .out = out, .log = log };
    // Only the names are held for the whole run: about 10 MB for 200,000 files.
    try job.list(arena);

    var group: Io.Group = .init;
    for (1..std.Thread.getCpuCount() catch 1) |_| group.async(io, FolderJob.work, .{&job});
    job.work();
    try group.await(io);
    return .{ .decoded = job.decoded.raw, .copied = job.copied.raw, .failed = job.failed.raw };
}

/// Refuses folders where writing the output would add to or overwrite the input.
fn checkSeparate(arena: Allocator, io: Io, cwd: Io.Dir, in: Io.Dir, in_path: []const u8, out_path: []const u8) !void {
    const in_real = try realPath(arena, io, cwd, in_path);
    const out_real = try realPath(arena, io, cwd, out_path);
    if (pathInside(in_real, out_real) != null) return error.OutputInsideInput;
    // `decode a/b a` writes a/b/b/x to a/b/x: only a problem when the input has that b/b folder.
    if (pathInside(out_real, in_real)) |rest| {
        if (in.access(io, rest, .{})) return error.OutputOverwritesInput else |_| {}
    }
}

/// The real path of a folder. If it does not exist yet, found from its closest existing parent.
fn realPath(arena: Allocator, io: Io, cwd: Io.Dir, path: []const u8) ![]const u8 {
    var existing: ?[]const u8 = path;
    while (existing) |folder| : (existing = std.fs.path.dirname(folder)) {
        const real = cwd.realPathFileAlloc(io, folder, arena) catch |err| switch (err) {
            error.FileNotFound => continue,
            else => |e| return e,
        };
        return std.fs.path.resolve(arena, &.{ real, trimSep(path[folder.len..]) });
    }
    return std.fs.path.resolve(arena, &.{ try cwd.realPathFileAlloc(io, ".", arena), path });
}

/// What is left of `path` below `folder` ("" for the folder itself), or null if it is elsewhere.
fn pathInside(folder: []const u8, path: []const u8) ?[]const u8 {
    if (!std.mem.startsWith(u8, path, folder)) return null;
    const rest = path[folder.len..];
    // "/a" does not contain "/ab", but "/" contains "/ab".
    if (rest.len > 0 and !std.fs.path.isSep(rest[0]) and !std.fs.path.isSep(folder[folder.len - 1])) return null;
    return trimSep(rest);
}

fn trimSep(path: []const u8) []const u8 {
    return if (path.len > 0 and std.fs.path.isSep(path[0])) path[1..] else path;
}

const FolderJob = struct {
    gpa: Allocator,
    io: Io,
    in: Io.Dir,
    out: Io.Dir,
    log: *Io.Writer,
    log_lock: Io.Mutex = .init,
    paths: std.ArrayList([]const u8) = .empty,
    next: Counter = .init(0),
    decoded: Counter = .init(0),
    copied: Counter = .init(0),
    failed: Counter = .init(0),

    const Counter = std.atomic.Value(usize);

    /// Finds every file to process and creates the folders they go to.
    fn list(job: *FolderJob, arena: Allocator) !void {
        var folders: std.ArrayList([]const u8) = .empty;
        try folders.append(arena, "");
        while (folders.pop()) |folder| {
            job.listFolder(arena, folder, &folders) catch |err| {
                if (err == error.OutOfMemory or folder.len == 0) return err;
                job.fail(folder, err);
            };
        }
    }

    fn listFolder(job: *FolderJob, arena: Allocator, folder: []const u8, folders: *std.ArrayList([]const u8)) !void {
        const io = job.io;
        const is_root = folder.len == 0;
        const dir = if (is_root) job.in else try job.in.openDir(io, folder, .{ .iterate = true });
        defer if (!is_root) dir.close(io);
        var it = dir.iterate();
        while (try it.next(io)) |entry| {
            const path = try std.fs.path.join(arena, &.{ folder, entry.name });
            const kind = entryKind(io, dir, entry) catch |err| {
                job.fail(path, err);
                continue;
            };
            switch (kind) {
                .file, .unknown => try job.paths.append(arena, path),
                .directory => {
                    job.out.createDirPath(io, path) catch |err| {
                        job.fail(path, err);
                        continue;
                    };
                    try folders.append(arena, path);
                },
                else => job.fail(path, error.NotAFile),
            }
        }
    }

    /// Links to files count as files. Links to folders are not followed: they may loop.
    fn entryKind(io: Io, dir: Io.Dir, entry: Io.Dir.Entry) !Io.File.Kind {
        if (entry.kind == .file or entry.kind == .directory) return entry.kind;
        // A link, or a file system that does not give the kind when listing.
        const target = try dir.statFile(io, entry.name, .{});
        if (target.kind != .directory) return target.kind;
        return (try dir.statFile(io, entry.name, .{ .follow_symlinks = false })).kind;
    }

    fn work(job: *FolderJob) void {
        while (true) {
            const i = job.next.fetchAdd(1, .monotonic);
            if (i >= job.paths.items.len) return;
            const path = job.paths.items[i];
            if (std.ascii.endsWithIgnoreCase(path, ".igcz")) {
                if (job.decode(path)) count(&job.decoded) else |err| job.fail(path, err);
            } else {
                if (job.copy(path)) count(&job.copied) else |err| job.fail(path, err);
            }
        }
    }

    fn decode(job: *FolderJob, path: []const u8) !void {
        var capped: CappedAllocator = .{ .child = job.gpa, .left = max_file_memory };
        const gpa = capped.allocator();
        const input = try job.in.readFileAlloc(job.io, path, gpa, .unlimited);
        defer gpa.free(input);
        const output = try igcz.decode(gpa, input);
        defer gpa.free(output);

        const out_path = path[0 .. path.len - 1]; // .igcz to .igc, whatever the case
        var file = try job.out.createFile(job.io, out_path, .{});
        errdefer job.out.deleteFile(job.io, out_path) catch {}; // no half-written flight on a full disk
        defer file.close(job.io);
        try file.writeStreamingAll(job.io, output);
    }

    fn copy(job: *FolderJob, path: []const u8) !void {
        if (std.ascii.endsWithIgnoreCase(path, ".igc")) {
            // x.igc next to x.igcz: both would be written to x.igc.
            const igcz_path = try std.mem.concat(job.gpa, u8, &.{ path, "z" });
            defer job.gpa.free(igcz_path);
            if (job.in.statFile(job.io, igcz_path, .{})) |stat| {
                if (stat.kind == .file) return error.SameNameAsDecodedFile;
            } else |_| {}
        }
        try job.in.copyFile(path, job.out, path, job.io, .{});
    }

    fn count(counter: *Counter) void {
        _ = counter.fetchAdd(1, .monotonic);
    }

    fn fail(job: *FolderJob, path: []const u8, err: anyerror) void {
        count(&job.failed);
        job.log_lock.lockUncancelable(job.io);
        defer job.log_lock.unlock(job.io);
        job.log.print("ERROR {s}: {t}\n", .{ path, err }) catch {};
        job.log.flush() catch {};
    }
};

/// A damaged .igcz can claim billions of fixes: it must fail alone, not take the machine's memory.
/// A 7 MB flight needs about 30 MB.
const max_file_memory = 1 << 30;

const CappedAllocator = struct {
    child: Allocator,
    left: usize,

    fn allocator(c: *CappedAllocator) Allocator {
        return .{ .ptr = c, .vtable = &.{ .alloc = alloc, .resize = resize, .remap = remap, .free = free } };
    }

    fn alloc(ctx: *anyopaque, len: usize, alignment: std.mem.Alignment, ret_addr: usize) ?[*]u8 {
        const c: *CappedAllocator = @ptrCast(@alignCast(ctx));
        if (len > c.left) return null;
        const ptr = c.child.rawAlloc(len, alignment, ret_addr) orelse return null;
        c.left -= len;
        return ptr;
    }

    fn resize(ctx: *anyopaque, memory: []u8, alignment: std.mem.Alignment, new_len: usize, ret_addr: usize) bool {
        const c: *CappedAllocator = @ptrCast(@alignCast(ctx));
        if (new_len -| memory.len > c.left) return false;
        if (!c.child.rawResize(memory, alignment, new_len, ret_addr)) return false;
        c.left = c.left + memory.len - new_len;
        return true;
    }

    fn remap(ctx: *anyopaque, memory: []u8, alignment: std.mem.Alignment, new_len: usize, ret_addr: usize) ?[*]u8 {
        const c: *CappedAllocator = @ptrCast(@alignCast(ctx));
        if (new_len -| memory.len > c.left) return null;
        const ptr = c.child.rawRemap(memory, alignment, new_len, ret_addr) orelse return null;
        c.left = c.left + memory.len - new_len;
        return ptr;
    }

    fn free(ctx: *anyopaque, memory: []u8, alignment: std.mem.Alignment, ret_addr: usize) void {
        const c: *CappedAllocator = @ptrCast(@alignCast(ctx));
        c.child.rawFree(memory, alignment, ret_addr);
        c.left += memory.len;
    }
};

const Stats = struct {
    ok: usize = 0,
    refused: usize = 0,
    failed: usize = 0,
    igc_bytes: u64 = 0,
    igcz_bytes: u64 = 0,
    encode_ns: i96 = 0,
    decode_ns: i96 = 0,

    fn print(s: Stats) void {
        const mb = @as(f64, @floatFromInt(s.igc_bytes)) / 1e6;
        std.debug.print(
            \\{d} converted, {d} refused, {d} failed
            \\IGC  {d:.2} MB
            \\IGCZ {d:.2} MB ({d:.1}x smaller)
            \\encode {d:.1} MB of IGC per second, decode {d:.1} MB per second (one thread)
            \\
        , .{
            s.ok,
            s.refused,
            s.failed,
            mb,
            @as(f64, @floatFromInt(s.igcz_bytes)) / 1e6,
            @as(f64, @floatFromInt(s.igc_bytes)) / @max(@as(f64, @floatFromInt(s.igcz_bytes)), 1),
            mb / seconds(s.encode_ns),
            mb / seconds(s.decode_ns),
        });
    }

    fn seconds(ns: i96) f64 {
        return @max(@as(f64, @floatFromInt(ns)) / 1e9, 1e-9);
    }
};

/// Encodes then decodes one file, and checks it comes back byte for byte.
fn check(gpa: std.mem.Allocator, io: std.Io, dir: std.Io.Dir, name: []const u8, stats: *Stats) void {
    const raw = readFlight(gpa, io, dir, name) catch |err| {
        stats.failed += 1;
        std.debug.print("UNREADABLE {s}: {t}\n", .{ name, err });
        return;
    };
    defer gpa.free(raw);

    const t0: std.Io.Timestamp = .now(io, .awake);
    const encoded = igcz.encode(gpa, raw) catch |err| {
        if (err == error.MidnightRollover) stats.refused += 1 else stats.failed += 1;
        std.debug.print("{s} {s}: {t}\n", .{ if (err == error.MidnightRollover) "REFUSED" else "FAILED", name, err });
        return;
    };
    defer gpa.free(encoded);
    const t1: std.Io.Timestamp = .now(io, .awake);
    const decoded = igcz.decode(gpa, encoded) catch |err| {
        stats.failed += 1;
        std.debug.print("FAILED {s}: decode {t}\n", .{ name, err });
        return;
    };
    defer gpa.free(decoded);
    const t2: std.Io.Timestamp = .now(io, .awake);

    if (!std.mem.eql(u8, decoded, raw)) {
        stats.failed += 1;
        std.debug.print("FAILED {s}: decoded file differs from the original\n", .{name});
        return;
    }
    stats.ok += 1;
    stats.igc_bytes += raw.len;
    stats.igcz_bytes += encoded.len;
    stats.encode_ns += t0.durationTo(t1).toNanoseconds();
    stats.decode_ns += t1.durationTo(t2).toNanoseconds();
}

fn readFlight(gpa: std.mem.Allocator, io: std.Io, dir: std.Io.Dir, name: []const u8) ![]u8 {
    const data = try dir.readFileAlloc(io, name, gpa, .unlimited);
    if (!std.mem.endsWith(u8, name, ".gz")) return data;
    defer gpa.free(data);
    var in: std.Io.Reader = .fixed(data);
    const window = try gpa.alloc(u8, std.compress.flate.max_window_len);
    defer gpa.free(window);
    var gz: std.compress.flate.Decompress = .init(&in, .gzip, window);
    var out: std.Io.Writer.Allocating = .init(gpa);
    defer out.deinit();
    _ = try gz.reader.streamRemaining(&out.writer);
    return out.toOwnedSlice();
}

const testing = std.testing;

/// Runs `decodeFolder` on paths relative to a temporary folder.
fn testDecodeFolder(tmp: std.testing.TmpDir, in_path: []const u8, out_path: []const u8, log: *Io.Writer.Allocating) !Totals {
    return decodeFolder(testing.allocator, testing.io, tmp.dir, in_path, out_path, &log.writer);
}

fn testWrite(dir: Io.Dir, path: []const u8, data: []const u8) !void {
    if (std.fs.path.dirname(path)) |parent| try dir.createDirPath(testing.io, parent);
    try dir.writeFile(testing.io, .{ .sub_path = path, .data = data });
}

fn testWriteIgcz(dir: Io.Dir, path: []const u8, igc: []const u8) !void {
    const encoded = try igcz.encode(testing.allocator, igc);
    defer testing.allocator.free(encoded);
    try testWrite(dir, path, encoded);
}

fn expectFile(dir: Io.Dir, path: []const u8, expected: []const u8) !void {
    const data = try dir.readFileAlloc(testing.io, path, testing.allocator, .unlimited);
    defer testing.allocator.free(data);
    try testing.expectEqualStrings(expected, data);
}

fn expectMissing(dir: Io.Dir, path: []const u8) !void {
    try testing.expectError(error.FileNotFound, dir.access(testing.io, path, .{}));
}

test "decode a folder" {
    var tmp = testing.tmpDir(.{});
    defer tmp.cleanup();
    var log: Io.Writer.Allocating = .init(testing.allocator);
    defer log.deinit();

    // Enough files for several threads to work at the same time.
    for (0..200) |i| {
        var path_buf: [64]u8 = undefined;
        var igc_buf: [64]u8 = undefined;
        const path = try std.fmt.bufPrint(&path_buf, "in/flights/{d}/{d}.igcz", .{ 2000 + i % 20, i });
        try testWriteIgcz(tmp.dir, path, try std.fmt.bufPrint(&igc_buf, "B1159204549164N00614910EA01170{d:0>5}\r\n", .{i}));
    }
    try testWriteIgcz(tmp.dir, "in/a/b/c/deep.igcz", "HFDTE130621\nB1159204549164N00614910EA0117001308\n");
    try testWriteIgcz(tmp.dir, "in/UPPER.IGCZ", "AXXX\n");
    try testWrite(tmp.dir, "in/README.txt", "not a flight\n");
    try testWrite(tmp.dir, "in/a/plain.igc", "AXXX already decoded\n");
    try tmp.dir.createDirPath(testing.io, "in/empty");
    try testWrite(tmp.dir, "in/a/b/corrupt.igcz", "IGCZ" ++ [_]u8{igcz.version} ++ [_]u8{ 0x00, 0xFF });
    try testWrite(tmp.dir, "in/a/not-igcz.igcz", "hello");

    const totals = try testDecodeFolder(tmp, "in", "new/out", &log);
    try testing.expectEqual(Totals{ .decoded = 202, .copied = 2, .failed = 2 }, totals);

    var out = try tmp.dir.openDir(testing.io, "new/out", .{});
    defer out.close(testing.io);
    for (0..200) |i| {
        var path_buf: [64]u8 = undefined;
        var igc_buf: [64]u8 = undefined;
        const path = try std.fmt.bufPrint(&path_buf, "flights/{d}/{d}.igc", .{ 2000 + i % 20, i });
        try expectFile(out, path, try std.fmt.bufPrint(&igc_buf, "B1159204549164N00614910EA01170{d:0>5}\r\n", .{i}));
    }
    try expectFile(out, "a/b/c/deep.igc", "HFDTE130621\nB1159204549164N00614910EA0117001308\n");
    try expectFile(out, "UPPER.IGC", "AXXX\n");
    try expectFile(out, "README.txt", "not a flight\n");
    try expectFile(out, "a/plain.igc", "AXXX already decoded\n");
    try out.access(testing.io, "empty", .{});
    try expectMissing(out, "a/b/corrupt.igc");
    try expectMissing(out, "a/b/c/deep.igcz");

    const sep = std.fs.path.sep_str;
    const corrupt = "ERROR a" ++ sep ++ "b" ++ sep ++ "corrupt.igcz: Corrupt\n";
    try testing.expect(std.mem.indexOf(u8, log.written(), corrupt) != null);
    try testing.expect(std.mem.indexOf(u8, log.written(), "not-igcz.igcz: NotIgcz\n") != null);
}

test "decoding a folder into itself is refused" {
    var tmp = testing.tmpDir(.{});
    defer tmp.cleanup();
    var log: Io.Writer.Allocating = .init(testing.allocator);
    defer log.deinit();
    try testWriteIgcz(tmp.dir, "in/x.igcz", "AXXX\n");

    for ([_][]const u8{ "in", "in/", "./in", "in/out", "in/new/out", "new/../in/out" }) |out_path| {
        try testing.expectError(error.OutputInsideInput, testDecodeFolder(tmp, "in", out_path, &log));
    }
    try testing.expectError(error.OutputInsideInput, testDecodeFolder(tmp, ".", "out", &log));
    try expectMissing(tmp.dir, "in/out");
    try expectMissing(tmp.dir, "in/new");

    // Same first letters, but not inside.
    const totals = try testDecodeFolder(tmp, "in", "in-decoded", &log);
    try testing.expectEqual(Totals{ .decoded = 1, .copied = 0, .failed = 0 }, totals);
}

test "decoding a folder into its parent" {
    var tmp = testing.tmpDir(.{});
    defer tmp.cleanup();
    var log: Io.Writer.Allocating = .init(testing.allocator);
    defer log.deinit();
    try testWriteIgcz(tmp.dir, "in/2020/x.igcz", "AXXX\n");
    _ = try testDecodeFolder(tmp, "in", ".", &log);
    try expectFile(tmp.dir, "2020/x.igc", "AXXX\n");

    // in/in/note would overwrite in/note.
    try testWrite(tmp.dir, "in/note", "outer");
    try testWrite(tmp.dir, "in/in/note", "inner");
    try testing.expectError(error.OutputOverwritesInput, testDecodeFolder(tmp, "in", ".", &log));
    try expectFile(tmp.dir, "in/note", "outer");
}

test "x.igc next to x.igcz is reported, not overwritten" {
    var tmp = testing.tmpDir(.{});
    defer tmp.cleanup();
    var log: Io.Writer.Allocating = .init(testing.allocator);
    defer log.deinit();
    try testWriteIgcz(tmp.dir, "in/x.igcz", "AXXX decoded\n");
    try testWrite(tmp.dir, "in/x.igc", "AXXX other\n");
    const totals = try testDecodeFolder(tmp, "in", "out", &log);
    try testing.expectEqual(Totals{ .decoded = 1, .copied = 0, .failed = 1 }, totals);
    try testing.expectEqualStrings("ERROR x.igc: SameNameAsDecodedFile\n", log.written());
    try expectFile(tmp.dir, "out/x.igc", "AXXX decoded\n");
}

test "a damaged file cannot take all the memory" {
    var tmp = testing.tmpDir(.{});
    defer tmp.cleanup();
    var log: Io.Writer.Allocating = .init(testing.allocator);
    defer log.deinit();
    const igc = "B1159204549164N00614910EA0117001308\n";
    const encoded = try igcz.encode(testing.allocator, igc);
    defer testing.allocator.free(encoded);
    // The fix count (1, so 0x02 as a varint) comes right after the deflated text, before "no invalid fixes".
    const at = std.mem.lastIndexOf(u8, encoded, &.{ 0x02, 0x00 }).?;
    const damaged = try std.mem.concat(testing.allocator, u8, &.{ encoded[0..at], &.{ 0xFE, 0xFF, 0xFF, 0xFF, 0x7F }, encoded[at + 1 ..] });
    defer testing.allocator.free(damaged);
    try testWrite(tmp.dir, "in/huge.igcz", damaged);
    const totals = try testDecodeFolder(tmp, "in", "out", &log);
    try testing.expectEqual(Totals{ .decoded = 0, .copied = 0, .failed = 1 }, totals);
    try testing.expectEqualStrings("ERROR huge.igcz: OutOfMemory\n", log.written());
}
