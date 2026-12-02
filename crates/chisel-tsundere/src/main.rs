//! The `chisel` binary with the bytecode back end: chisel-cli's protocol, a bundle's bytecode file
//! made by tsundere's compiler.

fn main() {
    chisel_cli::run(Some(chisel_tsundere::bytecode))
}
