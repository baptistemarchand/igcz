const std = @import("std");

pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});

    const igcz = b.addModule("igcz", .{
        .root_source_file = b.path("src/igcz.zig"),
        .target = target,
        .optimize = optimize,
    });
    // Shared with the Python reference implementation: one primer, one format.
    igcz.addAnonymousImport("primer", .{ .root_source_file = b.path("experiments/primer.txt") });
    igcz.addAnonymousImport("prefill", .{ .root_source_file = b.path("experiments/prefill_v7.bin") });

    const exe = b.addExecutable(.{
        .name = "igcz",
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/main.zig"),
            .target = target,
            .optimize = optimize,
            .imports = &.{.{ .name = "igcz", .module = igcz }},
        }),
    });
    b.installArtifact(exe);

    const run = b.addRunArtifact(exe);
    if (b.args) |args| run.addArgs(args);
    b.step("run", "Run the igcz command line tool").dependOn(&run.step);

    // The browser converter: `zig build wasm` writes web/igcz.wasm next to the page.
    const wasm_target = b.resolveTargetQuery(.{ .cpu_arch = .wasm32, .os_tag = .freestanding });
    const wasm_igcz = b.createModule(.{
        .root_source_file = b.path("src/igcz.zig"),
        .target = wasm_target,
        .optimize = .ReleaseSmall,
    });
    wasm_igcz.addAnonymousImport("primer", .{ .root_source_file = b.path("experiments/primer.txt") });
    wasm_igcz.addAnonymousImport("prefill", .{ .root_source_file = b.path("experiments/prefill_v7.bin") });
    const wasm = b.addExecutable(.{
        .name = "igcz",
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/wasm.zig"),
            .target = wasm_target,
            .optimize = .ReleaseSmall,
            .imports = &.{.{ .name = "igcz", .module = wasm_igcz }},
        }),
    });
    wasm.entry = .disabled;
    wasm.rdynamic = true;
    const update_web = b.addUpdateSourceFiles();
    update_web.addCopyFileToSource(wasm.getEmittedBin(), "web/igcz.wasm");
    b.step("wasm", "Build web/igcz.wasm for the browser converter").dependOn(&update_web.step);

    // The Python package: `zig build python` writes the shared library next to its module.
    const capi = b.addLibrary(.{
        .name = "igcz",
        .linkage = .dynamic,
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/capi.zig"),
            .target = target,
            .optimize = optimize,
            .strip = optimize != .Debug,
            .imports = &.{.{ .name = "igcz", .module = igcz }},
        }),
    });
    const update_python = b.addUpdateSourceFiles();
    update_python.addCopyFileToSource(capi.getEmittedBin(), b.fmt("python/src/igcz/{s}", .{capi.out_filename}));
    b.step("python", "Build the shared library of the Python package").dependOn(&update_python.step);

    const test_step = b.step("test", "Run the unit tests");
    for ([_]*std.Build.Module{ igcz, exe.root_module }) |module| {
        test_step.dependOn(&b.addRunArtifact(b.addTest(.{ .root_module = module })).step);
    }
}
