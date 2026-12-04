// Flags the CLI adds itself, so a schema field may not use them as its flag
// name. A field with one of these names needs a `flags` rename in the manifest.
//
// Two places read this list: scripts/generate-commands.mjs (the clash check)
// and the `reserved_flags_match_the_program` test in crates/nocal/src/spec.rs.
// That test builds the real program and a generated command with every
// runtime flag, and fails when this list and the program disagree. So a new
// global flag cannot slip past the check.

/** Global flags on the `nocal` program. */
export const GLOBAL_FLAGS = ["json", "api-url", "profile", "help", "version"];

/** Flags `crates/nocal/src/spec.rs` adds to a generated command. */
export const RUNTIME_FLAGS = ["limit", "cursor", "yes", "input", "output", "field", "raw-field"];

export const RESERVED_FLAGS = new Set([...GLOBAL_FLAGS, ...RUNTIME_FLAGS]);
