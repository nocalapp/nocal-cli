#!/usr/bin/env node
// Starts the nocal program for this computer.
//
// nocal is one native program (written in Rust). npm installs it from one
// of the per-platform packages in optionalDependencies: npm installs only
// the one whose "os" and "cpu" match this computer. This file finds that
// package and runs its program with the same arguments, input and output,
// and exits as the program does. It has no dependencies, and it must run
// on every Node.js version in package.json "engines".
"use strict";

const PACKAGES = {
  "darwin arm64": "@nocal/cli-darwin-arm64",
  "darwin x64": "@nocal/cli-darwin-x64",
  "linux arm64": "@nocal/cli-linux-arm64",
  "linux x64": "@nocal/cli-linux-x64",
  "win32 x64": "@nocal/cli-win32-x64",
};

const platform = process.platform;
const windows = platform === "win32";
const INSTALL_SCRIPT = windows
  ? "In PowerShell: irm https://nocal.app/install.ps1 | iex"
  : "curl -fsSL https://nocal.app/install.sh | sh";

function fail(message) {
  process.stderr.write("nocal: " + message + "\n");
  process.exit(1);
}

const name = PACKAGES[platform + " " + process.arch];
if (!name) {
  fail(
    "npm has no nocal program for this computer (" + platform + " " + process.arch + "). " +
      "Install nocal another way: " + INSTALL_SCRIPT,
  );
}

let file;
try {
  file = require.resolve(name + "/bin/" + (windows ? "nocal.exe" : "nocal"));
} catch (error) {
  fail(
    "The nocal program for this computer (" + name + ") is not installed. " +
      "npm skips it when optional dependencies are turned off (--no-optional, --omit=optional, " +
      "or omit=optional in .npmrc). Install nocal again without that: npm install -g @nocal/cli\n" +
      "In a project, a package-lock.json made on another kind of computer can also skip it: " +
      "delete node_modules and package-lock.json, then install again.\n" +
      "Or install nocal without npm: " + INSTALL_SCRIPT,
  );
}

const args = process.argv.slice(2);

// Check that the file is a program for this kind of computer before
// starting it. On Linux a file that is not a program would otherwise run
// through /bin/sh (execvp does that on ENOEXEC), and a failed execve aborts
// Node.js (exit 134) instead of throwing.
const kind = programKind(file);
if (kind === "other") {
  fail(file + " is not a nocal program. Install @nocal/cli again.");
}

// Where Node.js can (macOS and Linux, Node.js 22.15 or later), become the
// program: no Node.js stays in memory, and signals and the exit code are
// the program's own.
if (!windows && kind === "program" && typeof process.execve === "function") {
  process.execve(file, [file].concat(args), process.env);
}

// "program" when the file starts like a program (Windows: MZ; macOS and
// Linux: ELF or Mach-O) and can run, "other" when it can run but is not a
// program, and "unknown" when it can't run or can't be read: then the
// child below reports why.
function programKind(path) {
  const fs = require("fs");
  try {
    if (!windows) fs.accessSync(path, fs.constants.X_OK);
    const head = Buffer.alloc(4);
    const fd = fs.openSync(path, "r");
    let read;
    try {
      read = fs.readSync(fd, head, 0, 4, 0);
    } finally {
      fs.closeSync(fd);
    }
    const magic = head.toString("hex", 0, read);
    if (windows) return magic.indexOf("4d5a") === 0 ? "program" : "other";
    // ELF, Mach-O 64-bit (both byte orders) and universal (fat) binaries.
    const programs = ["7f454c46", "cffaedfe", "feedfacf", "cafebabe", "cafebabf"];
    return programs.indexOf(magic) !== -1 ? "program" : "other";
  } catch (error) {
    return "unknown";
  }
}

let child;
try {
  child = require("child_process").spawn(file, args, { stdio: "inherit" });
} catch (error) {
  // Some failures (like ENOEXEC) throw here instead of an "error" event.
  fail("Could not start " + file + ": " + error.message);
}
child.on("error", function (error) {
  fail("Could not start " + file + ": " + error.message);
});

// A terminal sends Ctrl-C (and a hangup) to the program too, so this
// process only stays alive for them. A signal sent to this process alone
// (like `kill`) is passed on.
const ignore = windows ? ["SIGINT"] : ["SIGINT", "SIGQUIT", "SIGHUP"];
ignore.forEach(function (signal) {
  process.on(signal, function () {});
});
process.on("SIGTERM", function () {
  child.kill("SIGTERM");
});

child.on("exit", function (code, signal) {
  if (signal) {
    // End this process with the same signal, so the caller sees it.
    // (Not SIGUSR1: it starts Node.js's debugger instead.)
    if (signal !== "SIGUSR1") {
      process.removeAllListeners(signal);
      process.kill(process.pid, signal);
    }
    const number = require("os").constants.signals[signal] || 0;
    process.exit(128 + number);
  }
  process.exit(code === null ? 1 : code);
});
