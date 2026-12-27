// @chip:circuit-pure
//! Table-driven error hints for common tool friction failures (`read_file` / `fs.read_batch`
//! on binary images, and `exec_command` missing-binary mismatches such as `apply_patch`).

use pipeline_runtime::operators::{cmp, logic, lut, mux, parse_gate};
use std::path::Path;

const IMAGE_FILE_EXTENSIONS: &[(&str, ())] = &[
    ("png", ()),
    ("jpg", ()),
    ("jpeg", ()),
    ("webp", ()),
    ("gif", ()),
    ("bmp", ()),
    ("heic", ()),
    ("heif", ()),
    ("ico", ()),
    ("tif", ()),
    ("tiff", ()),
    ("avif", ()),
];

const SHELL_MISSING_TOOL_HINTS: &[(&str, &str)] = &[(
    "apply_patch",
    "`apply_patch` is not a shell binary in this runtime; use native `edit_file`, `fs.multi_edit`, or `write_file` instead.",
)];

pub fn is_image_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|ext| lut::contains_key(IMAGE_FILE_EXTENSIONS, &ext.as_str()).unwrap_or(false))
}

pub fn format_read_text_io_error(
    raw_path: &str,
    resolved_path: &Path,
    err: &std::io::Error,
) -> String {
    let base = format!("read {}: {err}", resolved_path.display());
    let is_image_utf8_err = logic::and(
        cmp::eq(err.kind(), std::io::ErrorKind::InvalidData),
        logic::or(
            is_image_file_path(resolved_path),
            is_image_file_path(Path::new(raw_path)),
        ),
    );
    mux::mux2_lazy(
        is_image_utf8_err,
        base,
        |b| {
            let resolved_str = resolved_path.display().to_string();
            let display_path =
                parse_gate::first_non_empty_or(&[Some(raw_path)], resolved_str.as_str());
            format!(
                "{b} | Hint: `{display_path}` is a binary image file (not UTF-8 text); call `read_image(path=\"{display_path}\")` instead of `read_file`."
            )
        },
        |b| b,
    )
}

fn output_reports_missing_command(lower_output: &str, cmd: &str) -> bool {
    let patterns = [
        format!("{cmd}: command not found"),
        format!("{cmd}: not found"),
        format!("'{cmd}': command not found"),
        format!("\"{cmd}\": command not found"),
        format!("command not found: {cmd}"),
        format!("not found: {cmd}"),
    ];
    patterns.iter().any(|pat| lower_output.contains(pat.as_str()))
}

pub fn shell_missing_tool_hint(exit_code: i32, output: &str) -> Option<&'static str> {
    let lower = output.to_ascii_lowercase();
    let looks_missing = logic::or3(
        cmp::eq(exit_code, 127),
        lower.contains("command not found"),
        lower.contains("not found"),
    );
    looks_missing
        .then(|| {
            appsdk_table_engine::find_rule(SHELL_MISSING_TOOL_HINTS, |(cmd, _)| {
                output_reports_missing_command(&lower, cmd)
            })
            .ok()
            .flatten()
            .map(|(_, hint)| *hint)
        })
        .flatten()
}

pub fn format_shell_command_failure(exit_code: i32, combined: &str) -> String {
    let base = format!("Command failed (exit code {exit_code}):\n{combined}");
    shell_missing_tool_hint(exit_code, combined)
        .map_or_else(|| base.clone(), |hint| format!("{base}\nHint: {hint}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    #[test]
    fn image_utf8_error_emits_read_image_hint() {
        for raw in ["shot.png", "dir/PHOTO.JPG", "assets/banner.webp"] {
            let err = Error::new(ErrorKind::InvalidData, "stream did not contain valid UTF-8");
            let msg = format_read_text_io_error(raw, Path::new(raw), &err);
            assert!(
                msg.contains(&format!("read_image(path=\"{raw}\")")),
                "expected read_image hint for {raw}, got: {msg}"
            );
        }
    }

    #[test]
    fn non_image_utf8_error_and_missing_image_do_not_emit_read_image_hint() {
        let utf8_err = Error::new(ErrorKind::InvalidData, "stream did not contain valid UTF-8");
        let bin_msg = format_read_text_io_error("data.bin", Path::new("data.bin"), &utf8_err);
        assert!(
            !bin_msg.contains("read_image"),
            "unexpected hint for non-image: {bin_msg}"
        );

        let missing_err = Error::new(ErrorKind::NotFound, "No such file or directory");
        let missing_msg =
            format_read_text_io_error("missing.png", Path::new("missing.png"), &missing_err);
        assert!(
            !missing_msg.contains("read_image"),
            "unexpected hint for missing image: {missing_msg}"
        );
    }

    #[test]
    fn shell_missing_tool_hint_handles_bash_and_zsh_apply_patch() {
        let bash = format_shell_command_failure(127, "bash: line 1: apply_patch: command not found");
        assert!(bash.contains("edit_file"), "got: {bash}");
        assert!(bash.contains("fs.multi_edit"), "got: {bash}");
        assert!(bash.contains("write_file"), "got: {bash}");

        let zsh = format_shell_command_failure(127, "zsh:1: command not found: apply_patch");
        assert!(zsh.contains("edit_file"), "got: {zsh}");

        let sh = format_shell_command_failure(127, "/bin/sh: apply_patch: not found");
        assert!(sh.contains("edit_file"), "got: {sh}");
    }

    #[test]
    fn shell_missing_tool_hint_ignores_unrelated_commands_and_normal_matches() {
        assert_eq!(
            shell_missing_tool_hint(127, "bash: foo_bar: command not found"),
            None
        );
        assert_eq!(
            shell_missing_tool_hint(1, "crates/x.rs:10: apply_patch"),
            None
        );
    }
}
