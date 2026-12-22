mod battery;
mod mutants;
mod regex_engine;
mod source_languages;

use std::env;
use std::process::ExitCode;

fn print_usage() {
    println!(
        "usage: gate-runner <subcommand> [args...]\n\
         \n\
         subcommands:\n\
           battery-crates [REPO_ROOT]\n\
           battery-om [REPO_ROOT]\n\
           battery-workflows [REPO_ROOT]\n\
           check-source-languages [REPO_ROOT]\n\
           mutants <crate> [FILTER] [--repo-root PATH]"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        print_usage();
        return ExitCode::from(2);
    };
    let code = match cmd.as_str() {
        "-h" | "--help" => {
            print_usage();
            0
        }
        "battery-crates" => battery::run_battery_crates(rest),
        "battery-om" => battery::run_battery_om(rest),
        "battery-workflows" => battery::run_battery_workflows(rest),
        "check-source-languages" => source_languages::run_check_source_languages(rest),
        "mutants" => mutants::run_mutants(rest),
        other => {
            eprintln!("gate-runner: unknown subcommand '{other}'");
            print_usage();
            2
        }
    };
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use crate::battery::summarize_cargo_test_output;
    use crate::mutants::split_mutation_line;
    use crate::regex_engine::{Regex, replace_single_match};
    use crate::source_languages::{bash_quote, name_language};

    #[test]
    fn summarizes_cargo_test_lines() {
        let sample = "\
running 3 tests\n\
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n\
test result: FAILED. 10 passed; 2 failed; 1 ignored; 0 measured; 0 filtered out\n";
        assert_eq!(summarize_cargo_test_output(sample), (13, 2));
    }

    #[test]
    fn classifies_disallowed_languages() {
        assert_eq!(name_language("gemfile"), Some("ruby"));
        assert_eq!(name_language("foo.test.ts"), Some("javascript-typescript"));
        assert_eq!(name_language(".eslintrc.js"), Some("javascript-typescript"));
        assert_eq!(name_language("schema.sql"), Some("sql"));
        assert_eq!(name_language("script.py"), Some("python"));
        assert_eq!(name_language("helper.zsh"), Some("non-bash-shell"));
        assert_eq!(name_language("app.vue"), Some("other-scripting"));
        assert_eq!(name_language("main.rs"), None);
        assert_eq!(name_language("run.sh"), None);
    }

    #[test]
    fn splits_mutation_lines_with_empty_and_nonempty_replacements() {
        let line = "id-1 @@@ src/a.rs @@@ foo\\.bar\\(\\) @@@ baz()";
        assert_eq!(
            split_mutation_line(line),
            Some(("id-1", "src/a.rs", "foo\\.bar\\(\\)", "baz()"))
        );
        let empty_rep = "id-2 @@@ src/a.rs @@@ foo\\n @@@";
        assert_eq!(
            split_mutation_line(empty_rep),
            Some(("id-2", "src/a.rs", "foo\\n", ""))
        );
    }

    #[test]
    fn regex_handles_lookahead_and_end_anchor() {
        let src = "    template(scope.as_ref())\n    );\n";
        let out =
            replace_single_match(src, r"template\(scope\.as_ref\(\)\)(?=\s+\);)", "\"\"").unwrap();
        assert_eq!(out, "    \"\"\n    );\n");

        let eof_src = "}\nYieldNow::default().await;\n}\n}\n";
        let eof_out = replace_single_match(
            eof_src,
            r"\}\s*YieldNow::default\(\)\.await;\s*\}\s*\}\s*$",
            r"}\n }\n}\n",
        )
        .unwrap();
        assert_eq!(eof_out, "}\n }\n}\n");

        let re = Regex::compile(r"a+").unwrap();
        assert_eq!(re.find_all("aa b a"), vec![(0, 2), (5, 6)]);
    }

    #[test]
    fn bash_quote_matches_c_locale_printf_q() {
        assert_eq!(bash_quote(b"plain/file.rs"), "plain/file.rs");
        assert_eq!(bash_quote(b"space name.foo"), r"space\ name.foo");
        assert_eq!(bash_quote("café.py".as_bytes()), r"$'caf\303\251.py'");
        assert_eq!(bash_quote(b"line\nbreak"), r"$'line\nbreak'");
    }
}
