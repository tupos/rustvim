const std = @import("std");

pub fn build(b: *std.Build) void {
    const ghostty = b.dependency("ghostty", .{
        .target = b.standardTargetOptions(.{}),
        .optimize = b.standardOptimizeOption(.{}),
        .@"emit-lib-vt" = true,
        .@"emit-xcframework" = false,
    });
    b.installArtifact(ghostty.artifact("ghostty-vt-static"));
}
