// Console entry point for the terminal interface. No `windows_subsystem`
// attribute here on purpose: this binary needs a real console for the TUI.
fn main() {
    std::process::exit(projectz_lib::cli::run());
}
