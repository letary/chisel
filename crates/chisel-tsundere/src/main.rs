//! The `chisel` binary with the bytecode back end: chisel-cli's protocol with its bytecode mode
//! served by tsundere's compiler.

fn main() {
    chisel_cli::run(Some(chisel_tsundere::bytecode))
}
