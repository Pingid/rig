//! Shell glue for dynamic completion.
//!
//! clap's stock zsh and bash scripts assume `:` never appears in a value, which
//! breaks `alias:path`. Only the registration scripts are replaced here; fish
//! handles colons itself.

use clap_complete::env::{Bash, EnvCompleter, Fish, Shells};
use std::{ffi::OsString, io::Write, path::Path};

pub const SHELLS: Shells<'static> = Shells(&[&ColonBash, &ExternalFish, &ColonZsh]);

/// When the first positional argument after top-level options is a shorthand
/// target (`:` or `<alias>:[dir]`), inserts `"run"` before it so `rig : ls -<TAB>`
/// and `rig prod:<TAB>` route through `RunCmd`'s completers.
pub(crate) fn rewrite_external_run(
    cmd: &clap::Command,
    mut args: Vec<OsString>,
    index: usize,
) -> (Vec<OsString>, usize) {
    let mut i = 1; // skip binary name at args[0]
    while i < args.len() {
        let s = args[i].to_string_lossy();
        if s == "-t" || s == "--target" {
            i += 2;
            continue;
        }
        if s.starts_with("--target=") || s.starts_with("-t") && s.len() > 2 {
            i += 1;
            continue;
        }
        if s == "-v" || s == "--verbose" || s == "-i" || s == "--interactive" {
            i += 1;
            continue;
        }
        if s.starts_with('-') {
            i += 1;
            continue;
        }
        // Found the subcommand / shorthand target slot at `i`.
        if cmd.find_subcommand(&*s).is_none() && i <= index && crate::cmd::is_shorthand_target(&s) {
            args.insert(i, OsString::from("run"));
            return (args, index + 1);
        }
        break;
    }
    (args, index)
}

struct ColonZsh;

impl EnvCompleter for ColonZsh {
    fn name(&self) -> &'static str {
        "zsh"
    }

    fn is(&self, name: &str) -> bool {
        name == "zsh"
    }

    fn write_registration(
        &self,
        var: &str,
        name: &str,
        bin: &str,
        completer: &str,
        buf: &mut dyn Write,
    ) -> Result<(), std::io::Error> {
        // (Q) unescapes what's on the command line (`my\ dir`), since completers
        // want the real path. Candidates are grouped because each kind needs its
        // own suffix: `dir/` and `alias:` must not get a space after them.
        let script = r#"#compdef BIN
function _clap_dynamic_completer_NAME() {
    local -a lines dirs open other
    lines=("${(@f)$( \
        _CLAP_IFS=$'\n' \
        _CLAP_COMPLETE_INDEX=$(( CURRENT - 1 )) \
        VAR="zsh" \
        COMPLETER -- "${(@Q)words}" 2>/dev/null \
    )}")

    local line value desc
    for line in $lines; do
        value=${line%%$'\t'*}
        desc=""
        [[ $line == *$'\t'* ]] && desc=":${line#*$'\t'}"
        local escaped=${${value//\\/\\\\}//:/\\:}
        if [[ $value == */ ]]; then
            dirs+=("${escaped%/}$desc")
        elif [[ $value == *: ]]; then
            open+=("$escaped$desc")
        else
            other+=("$escaped$desc")
        fi
    done

    (( $#open )) && _describe -V 'values' open -S ''
    (( $#dirs )) && _describe -V 'values' dirs -S '/' -r '/'
    (( $#other )) && _describe -V 'values' other
}

compdef _clap_dynamic_completer_NAME BIN"#;
        writeln!(
            buf,
            "{}",
            script
                .replace("NAME", &name.replace('-', "_"))
                .replace("BIN", bin)
                .replace("VAR", var)
                .replace("COMPLETER", &crate::ssh::quote(completer))
        )
    }

    fn write_complete(
        &self,
        cmd: &mut clap::Command,
        mut args: Vec<OsString>,
        current_dir: Option<&Path>,
        buf: &mut dyn Write,
    ) -> Result<(), std::io::Error> {
        let index: usize = std::env::var("_CLAP_COMPLETE_INDEX")
            .ok()
            .and_then(|i| i.parse().ok())
            .unwrap_or_default();
        if args.len() == index {
            args.push("".into());
        }
        let (args, index) = rewrite_external_run(cmd, args, index);
        // One `value<TAB>help` per line; the script does all zsh-specific escaping.
        for candidate in clap_complete::engine::complete(cmd, args, index, current_dir)? {
            write!(buf, "{}", candidate.get_value().to_string_lossy())?;
            if let Some(help) = candidate.get_help() {
                let help = help.to_string();
                write!(buf, "\t{}", help.lines().next().unwrap_or_default())?;
            }
            writeln!(buf)?;
        }
        Ok(())
    }
}

struct ColonBash;

impl EnvCompleter for ColonBash {
    fn name(&self) -> &'static str {
        Bash.name()
    }

    fn is(&self, name: &str) -> bool {
        Bash.is(name)
    }

    fn write_registration(
        &self,
        var: &str,
        name: &str,
        bin: &str,
        completer: &str,
        buf: &mut dyn Write,
    ) -> Result<(), std::io::Error> {
        // `:` is in COMP_WORDBREAKS, so bash sees `a:/b` as the words `a`, `:`,
        // `/b`, and replaces only the text after the last colon. So: rejoin
        // adjacent words (COMP_LINE tells `a:/b` from `a: /b`) before asking for
        // candidates, then strip that prefix back off of each answer.
        let script = r#"
_clap_complete_NAME() {
    local IFS=$'\013'
    local -a words=()
    local i w n=-1 cword=0 prev="" rest=$COMP_LINE stripped
    for ((i = 0; i < ${#COMP_WORDS[@]}; i++)); do
        w=${COMP_WORDS[i]}
        stripped=${rest#"${rest%%[![:space:]]*}"}
        if ((n >= 0)) && [[ $stripped == "$rest" ]] && [[ $w == :* || $prev == *: ]]; then
            words[n]+=$w
        else
            n=$((n + 1))
            words[n]=$w
        fi
        rest=${stripped#"$w"}
        prev=$w
        ((i == COMP_CWORD)) && cword=$n
    done
    words=("${words[@]//\\/}")

    local cur=${words[cword]} prefix=""
    [[ $cur == *:* ]] && prefix=${cur%"${cur##*:}"}

    if compopt +o nospace 2> /dev/null; then
        local _CLAP_COMPLETE_SPACE=false
    else
        local _CLAP_COMPLETE_SPACE=true
    fi
    COMPREPLY=( $( \
        _CLAP_IFS="$IFS" \
        _CLAP_COMPLETE_INDEX="$cword" \
        _CLAP_COMPLETE_COMP_TYPE="${COMP_TYPE}" \
        _CLAP_COMPLETE_SPACE="$_CLAP_COMPLETE_SPACE" \
        VAR="bash" \
        "COMPLETER" -- "${words[@]}" \
    ) )
    if [[ $? != 0 ]]; then
        unset COMPREPLY
        return
    fi
    for i in "${!COMPREPLY[@]}"; do
        printf -v w '%q' "${COMPREPLY[i]#"$prefix"}"
        COMPREPLY[i]=$w
    done
    if [[ $_CLAP_COMPLETE_SPACE == false ]] && [[ "${COMPREPLY-}" =~ [=/:]$ ]]; then
        compopt -o nospace
    fi
}
if [[ "${BASH_VERSINFO[0]}" -eq 4 && "${BASH_VERSINFO[1]}" -ge 4 || "${BASH_VERSINFO[0]}" -gt 4 ]]; then
    complete -o nospace -o bashdefault -o nosort -F _clap_complete_NAME BIN
else
    complete -o nospace -o bashdefault -F _clap_complete_NAME BIN
fi
"#;
        writeln!(
            buf,
            "{}",
            script
                .replace("NAME", &name.replace('-', "_"))
                .replace("BIN", bin)
                .replace("VAR", var)
                .replace("COMPLETER", completer)
        )
    }

    fn write_complete(
        &self,
        cmd: &mut clap::Command,
        args: Vec<OsString>,
        current_dir: Option<&Path>,
        buf: &mut dyn Write,
    ) -> Result<(), std::io::Error> {
        let index: usize = std::env::var("_CLAP_COMPLETE_INDEX")
            .ok()
            .and_then(|i| i.parse().ok())
            .unwrap_or_default();
        let (args, index) = rewrite_external_run(cmd, args, index);
        unsafe {
            std::env::set_var("_CLAP_COMPLETE_INDEX", index.to_string());
        }
        Bash.write_complete(cmd, args, current_dir, buf)
    }
}

struct ExternalFish;

impl EnvCompleter for ExternalFish {
    fn name(&self) -> &'static str {
        Fish.name()
    }

    fn is(&self, name: &str) -> bool {
        Fish.is(name)
    }

    fn write_registration(
        &self,
        var: &str,
        name: &str,
        bin: &str,
        completer: &str,
        buf: &mut dyn Write,
    ) -> Result<(), std::io::Error> {
        Fish.write_registration(var, name, bin, completer, buf)
    }

    fn write_complete(
        &self,
        cmd: &mut clap::Command,
        args: Vec<OsString>,
        current_dir: Option<&Path>,
        buf: &mut dyn Write,
    ) -> Result<(), std::io::Error> {
        let index = args.len().saturating_sub(1);
        let (args, _) = rewrite_external_run(cmd, args, index);
        Fish.write_complete(cmd, args, current_dir, buf)
    }
}
