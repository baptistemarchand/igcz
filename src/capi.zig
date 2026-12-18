//! C entry points, for languages that load a shared library (the Python package uses them).
//!
//! `igcz_encode`, `igcz_encode_v7` and `igcz_decode` return null on success and the error name otherwise. On
//! success the result goes back to `igcz_free`; on failure there is nothing to free.

const std = @import("std");
const igcz = @import("igcz");

// Not the C allocator: without libc, one Linux build runs on both glibc and musl.
// Not smp_allocator: it relies on thread-local variables, which Zig 0.16 places at wrong
// addresses in aarch64-windows DLLs. Allocations are few and large, so this one is as fast.
const gpa = std.heap.page_allocator;

export fn igcz_encode(input: [*]const u8, len: usize, result: *[*]u8, result_len: *usize) ?[*:0]const u8 {
    return finish(igcz.encode(gpa, input[0..len]), result, result_len);
}

/// Research format: smaller files that `igcz_decode` also reads.
export fn igcz_encode_v7(input: [*]const u8, len: usize, result: *[*]u8, result_len: *usize) ?[*:0]const u8 {
    return finish(igcz.encodeV7(gpa, input[0..len]), result, result_len);
}

export fn igcz_decode(input: [*]const u8, len: usize, result: *[*]u8, result_len: *usize) ?[*:0]const u8 {
    return finish(igcz.decode(gpa, input[0..len]), result, result_len);
}

export fn igcz_free(result: [*]u8, len: usize) void {
    gpa.free(result[0..len]);
}

export fn igcz_version() u32 {
    return igcz.version;
}

fn finish(output: anyerror![]u8, result: *[*]u8, result_len: *usize) ?[*:0]const u8 {
    const bytes = output catch |err| return @errorName(err);
    result.* = bytes.ptr;
    result_len.* = bytes.len;
    return null;
}
