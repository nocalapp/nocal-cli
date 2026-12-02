import { Argument, type Command, type Option } from "commander";
import type { CommandModule } from "./types.js";

/**
 * `nocal completion bash|zsh|fish`: print a shell completion script.
 *
 * The script is built from the Commander tree at run time, so it covers the
 * curated and the generated commands, their flags, and the fixed values of
 * a flag or argument (Commander choices, such as enums from the schema).
 * It completes no ids (no API calls while you type).
 */

export const SHELLS = ["bash", "zsh", "fish"] as const;
export type Shell = (typeof SHELLS)[number];

/** Completion data for one flag. */
export interface CompletionOption {
  /** Long and short names, such as `["--field", "-F"]`. */
  names: string[];
  description: string;
  takesValue: boolean;
  /** Fixed values, if any. */
  choices: string[];
  /** The value is a local file path (`<file>` or `<path>`). */
  file: boolean;
}

/** Completion data for one command path. */
export interface CompletionNode {
  /** The command words after `nocal`, joined by spaces. The root is "". */
  path: string;
  subcommands: Array<{ name: string; description: string }>;
  /** Its own flags plus the global ones. */
  options: CompletionOption[];
  /** Fixed values per positional argument, in order. Empty when free. */
  args: string[][];
}

/** A value the shell scripts can hold without quoting trouble. */
const SAFE_WORD = /^[A-Za-z0-9_.:@/+=,%-]+$/;

const HELP_OPTION: CompletionOption = {
  names: ["--help", "-h"],
  description: "Show help",
  takesValue: false,
  choices: [],
  file: false,
};

function isHidden(command: Command): boolean {
  return Boolean((command as unknown as { _hidden?: boolean })._hidden);
}

function oneLine(text: string): string {
  const line = (text.split("\n")[0] ?? "").replace(/[\u0000-\u001f\u007f]/g, "").trim();
  return line.length > 80 ? `${line.slice(0, 77)}...` : line;
}

function toOption(option: Option): CompletionOption {
  const names = [option.long, option.short].filter((n): n is string => Boolean(n));
  const takesValue = option.required || option.optional;
  return {
    names,
    description: oneLine(option.description ?? ""),
    takesValue,
    choices: (option.argChoices ?? []).filter((c) => SAFE_WORD.test(c)),
    file: takesValue && /<(file|path)>|\[(file|path)\]/.test(option.flags),
  };
}

/** Walk the program and list every command path with its completions. */
export function completionTree(program: Command): CompletionNode[] {
  const globals = [...program.options.filter((o) => !o.hidden).map(toOption), HELP_OPTION];
  const nodes: CompletionNode[] = [];
  const visit = (command: Command, words: string[]) => {
    const subs = command.commands.filter((c) => !isHidden(c));
    const own = words.length === 0 ? [] : command.options.filter((o) => !o.hidden).map(toOption);
    const subcommands = subs.map((c) => ({ name: c.name(), description: oneLine(c.summary() || c.description()) }));
    if (words.length === 0) subcommands.push({ name: "help", description: "Show help for a command" });
    const args =
      words.length === 0
        ? []
        : command.registeredArguments.map((a) => (a.argChoices ?? []).filter((c) => SAFE_WORD.test(c)));
    nodes.push({ path: words.join(" "), subcommands, options: [...own, ...globals], args });
    for (const sub of subs) visit(sub, [...words, sub.name()]);
  };
  visit(program, []);
  // `nocal help <command>` completes the top-level commands.
  const root = nodes[0]!;
  nodes.push({
    path: "help",
    subcommands: [],
    options: globals,
    args: [root.subcommands.filter((s) => s.name !== "help").map((s) => s.name)],
  });
  return nodes;
}

const FILE_MARK = "__file__";

/** Single-quote for sh, bash and zsh. */
function sq(text: string): string {
  return `'${text.replace(/'/g, `'\\''`)}'`;
}

/** Single-quote for fish. */
function fq(text: string): string {
  return `'${text.replace(/\\/g, "\\\\").replace(/'/g, "\\'")}'`;
}

function valueFlags(node: CompletionNode): string[] {
  return node.options.filter((o) => o.takesValue).flatMap((o) => o.names);
}

/** `case` branches for a function of the command path. */
function caseBranches(nodes: CompletionNode[], body: (node: CompletionNode) => string | undefined): string {
  return nodes
    .map((node) => {
      const text = body(node);
      return text === undefined ? undefined : `    ${sq(node.path)}) ${text} ;;`;
    })
    .filter(Boolean)
    .join("\n");
}

/** `case "$1|$2"` branches: values per (path, flag) and per (path, argument position). */
function valueBranches(nodes: CompletionNode[], quote: (s: string) => string): string {
  const lines: string[] = [];
  for (const node of nodes) {
    for (const option of node.options) {
      if (!option.takesValue || (!option.file && option.choices.length === 0)) continue;
      const words = option.file ? FILE_MARK : option.choices.join(" ");
      const patterns = option.names.map((n) => quote(`${node.path}|${n}`)).join("|");
      lines.push(`    ${patterns}) echo ${quote(words)} ;;`);
    }
    node.args.forEach((choices, i) => {
      if (choices.length > 0) lines.push(`    ${quote(`${node.path}|${i}`)}) echo ${quote(choices.join(" "))} ;;`);
    });
  }
  return lines.join("\n");
}

export function bashScript(nodes: CompletionNode[]): string {
  return `# bash completion for nocal. Made by \`nocal completion bash\`.
# Load it in ~/.bashrc:  source <(nocal completion bash)

_nocal_subs() {
  case "$1" in
${caseBranches(nodes, (n) => (n.subcommands.length ? `echo ${sq(n.subcommands.map((s) => s.name).join(" "))}` : undefined))}
  esac
}

_nocal_flags() {
  case "$1" in
${caseBranches(nodes, (n) => `echo ${sq(n.options.flatMap((o) => o.names).join(" "))}`)}
  esac
}

_nocal_value_flags() {
  case "$1" in
${caseBranches(nodes, (n) => `echo ${sq(valueFlags(n).join(" "))}`)}
  esac
}

# Fixed values: "<path>|<flag>" for a flag, "<path>|<n>" for argument n.
_nocal_values() {
  case "$1|$2" in
${valueBranches(nodes, sq)}
  esac
}

_nocal_has() {
  case " $1 " in *" $2 "*) return 0 ;; esac
  return 1
}

_nocal() {
  local cur cmd="" w i skip=0 npos=0 values
  COMPREPLY=()
  cur="\${COMP_WORDS[COMP_CWORD]}"
  for ((i = 1; i < COMP_CWORD; i++)); do
    w="\${COMP_WORDS[i]}"
    if [[ $skip == 1 ]]; then skip=0; continue; fi
    if [[ $w == -* ]]; then
      if [[ $w != *=* ]] && _nocal_has "$(_nocal_value_flags "$cmd")" "$w"; then skip=1; fi
      continue
    fi
    if _nocal_has "$(_nocal_subs "$cmd")" "$w"; then
      cmd="\${cmd:+$cmd }$w"
      npos=0
    else
      npos=$((npos + 1))
    fi
  done
  if [[ $skip == 1 ]]; then
    values="$(_nocal_values "$cmd" "\${COMP_WORDS[COMP_CWORD-1]}")"
  elif [[ $cur == -* ]]; then
    values="$(_nocal_flags "$cmd")"
  else
    values="$(_nocal_subs "$cmd")"
    [[ -z $values ]] && values="$(_nocal_values "$cmd" "$npos")"
  fi
  if [[ $values == ${FILE_MARK} ]]; then
    type compopt >/dev/null 2>&1 && compopt -o filenames
    COMPREPLY=($(compgen -f -- "$cur"))
  else
    COMPREPLY=($(compgen -W "$values" -- "$cur"))
  fi
  return 0
}

complete -F _nocal nocal
`;
}

export function zshScript(nodes: CompletionNode[]): string {
  const described = (items: Array<{ name: string; description: string }>) =>
    `print -rl -- ${items.map((i) => sq(`${i.name.replace(/:/g, "\\:")}:${i.description}`)).join(" ")}`;
  return `#compdef nocal
# zsh completion for nocal. Made by \`nocal completion zsh\`.
# Load it in ~/.zshrc after compinit:  source <(nocal completion zsh)
# Or save it as _nocal in a directory on $fpath.

_nocal_subs() {
  case "$1" in
${caseBranches(nodes, (n) => (n.subcommands.length ? described(n.subcommands) : undefined))}
  esac
}

_nocal_sub_names() {
  case "$1" in
${caseBranches(nodes, (n) => (n.subcommands.length ? `echo ${sq(n.subcommands.map((s) => s.name).join(" "))}` : undefined))}
  esac
}

_nocal_flags() {
  case "$1" in
${caseBranches(nodes, (n) => described(n.options.flatMap((o) => o.names.map((name) => ({ name, description: o.description })))))}
  esac
}

_nocal_value_flags() {
  case "$1" in
${caseBranches(nodes, (n) => `echo ${sq(valueFlags(n).join(" "))}`)}
  esac
}

# Fixed values: "<path>|<flag>" for a flag, "<path>|<n>" for argument n.
_nocal_values() {
  case "$1|$2" in
${valueBranches(nodes, sq)}
  esac
}

_nocal_has() {
  [[ " $1 " == *" $2 "* ]]
}

_nocal() {
  local cmd="" w values i skip=0 npos=0
  local -a items
  for ((i = 2; i < CURRENT; i++)); do
    w=\${words[i]}
    if (( skip )); then skip=0; continue; fi
    if [[ $w == -* ]]; then
      if [[ $w != *=* ]] && _nocal_has "$(_nocal_value_flags "$cmd")" "$w"; then skip=1; fi
      continue
    fi
    if _nocal_has "$(_nocal_sub_names "$cmd")" "$w"; then
      cmd="\${cmd:+$cmd }$w"
      npos=0
    else
      npos=$((npos + 1))
    fi
  done
  if (( skip )); then
    values="$(_nocal_values "$cmd" "\${words[CURRENT-1]}")"
    if [[ $values == ${FILE_MARK} ]]; then
      _files
    else
      items=(\${=values})
      compadd -a items
    fi
    return
  fi
  if [[ \${words[CURRENT]} == -* ]]; then
    items=(\${(f)"$(_nocal_flags "$cmd")"})
    _describe -t options 'option' items
    return
  fi
  items=(\${(f)"$(_nocal_subs "$cmd")"})
  if (( \${#items} )); then
    _describe -t commands 'command' items
  else
    items=(\${=$(_nocal_values "$cmd" "$npos")})
    compadd -a items
  fi
}

if [[ "\${funcstack[1]}" == "_nocal" ]]; then
  _nocal "$@"
else
  compdef _nocal nocal
fi
`;
}

export function fishScript(nodes: CompletionNode[]): string {
  const root = nodes[0]!;
  const globalNames = new Set(root.options.flatMap((o) => o.names));
  const lines: string[] = [];
  const optionLine = (option: CompletionOption, condition: string | undefined) => {
    const parts = ["complete -c nocal"];
    if (condition) parts.push(`-n ${fq(condition)}`);
    for (const name of option.names) parts.push(name.startsWith("--") ? `-l ${name.slice(2)}` : `-s ${name.slice(1)}`);
    if (option.file) parts.push("-r -F");
    else if (option.choices.length > 0) parts.push(`-x -a ${fq(option.choices.join(" "))}`);
    else if (option.takesValue) parts.push("-x");
    if (option.description) parts.push(`-d ${fq(option.description)}`);
    lines.push(parts.join(" "));
  };
  for (const option of root.options) optionLine(option, undefined);
  for (const node of nodes) {
    const condition = `__nocal_is ${fq(node.path)}`;
    for (const sub of node.subcommands) {
      lines.push(`complete -c nocal -n ${fq(condition)} -a ${fq(sub.name)}${sub.description ? ` -d ${fq(sub.description)}` : ""}`);
    }
    for (const option of node.options) if (!option.names.some((n) => globalNames.has(n))) optionLine(option, condition);
    node.args.forEach((choices, i) => {
      if (choices.length > 0) {
        lines.push(`complete -c nocal -n ${fq(`${condition}; and __nocal_npos_is ${i}`)} -a ${fq(choices.join(" "))}`);
      }
    });
  }
  const fishCase = (fn: (n: CompletionNode) => string[]) =>
    nodes
      .map((n) => {
        const words = fn(n);
        return words.length ? `        case ${fq(n.path)}\n            printf '%s\\n' ${words.map(fq).join(" ")}` : undefined;
      })
      .filter(Boolean)
      .join("\n");
  return `# fish completion for nocal. Made by \`nocal completion fish\`.
# Save it:  nocal completion fish > ~/.config/fish/completions/nocal.fish

function __nocal_subs
    switch "$argv[1]"
${fishCase((n) => n.subcommands.map((s) => s.name))}
    end
end

function __nocal_value_flags
    switch "$argv[1]"
${fishCase(valueFlags)}
    end
end

# Prints the command path, then the number of arguments after it.
function __nocal_state
    set -l tokens (commandline -opc)
    set -e tokens[1]
    set -l cmd ''
    set -l skip 0
    set -l npos 0
    for w in $tokens
        if test $skip = 1
            set skip 0
            continue
        end
        if string match -q -- '-*' $w
            if not string match -q -- '*=*' $w; and contains -- $w (__nocal_value_flags "$cmd")
                set skip 1
            end
            continue
        end
        if contains -- $w (__nocal_subs "$cmd")
            set cmd (string trim -- "$cmd $w")
            set npos 0
        else
            set npos (math $npos + 1)
        end
    end
    printf '%s\\n' "$cmd" $npos
end

function __nocal_is
    set -l state (__nocal_state)
    test "$state[1]" = "$argv[1]"
end

function __nocal_npos_is
    set -l state (__nocal_state)
    test "$state[2]" = "$argv[1]"
end

complete -c nocal -f
${lines.join("\n")}
`;
}

export function completionScript(shell: Shell, program: Command): string {
  const nodes = completionTree(program);
  if (shell === "bash") return bashScript(nodes);
  if (shell === "zsh") return zshScript(nodes);
  return fishScript(nodes);
}

export const completionCommand: CommandModule = (program, ctx) => {
  program
    .command("completion")
    .description("Print a shell completion script for bash, zsh or fish")
    .addArgument(new Argument("<shell>", "The shell").choices(SHELLS))
    .addHelpText(
      "after",
      `
The script completes commands, subcommands, flags and fixed flag values. It
does not complete ids. It prints as plain text, even with --json.

Install:
  bash  Add to ~/.bashrc:  source <(nocal completion bash)
  zsh   Add to ~/.zshrc, after compinit:  source <(nocal completion zsh)
  fish  nocal completion fish > ~/.config/fish/completions/nocal.fish

Run it again after you update nocal, to pick up new commands.`,
    )
    .action((shell: Shell) => {
      // A script, not JSON: it goes to a file or to `source`.
      ctx.runtime.stdout.write(completionScript(shell, program));
    });
};
