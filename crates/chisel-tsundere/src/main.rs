//! The `chisel` binary with the bytecode back end: chisel-cli's protocol, a bundle's bytecode file
//! made by tsundere's compiler, and its declared types checked by the engine's rules (lib.rs).

fn main() {
    chisel_cli::run(Some(chisel_tsundere::BACK_END))
}
