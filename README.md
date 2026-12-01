## How to run
First, ensure you have the Rust toolchain installed, and the `cargo` command available on your PATH.

The other half of this project is at https://github.com/Omnikar/uiua-compiler. For this to work, you will first need to clone that repository, then, from within its directory, run:
```bash
cargo install --path .
```
This should install the `uiuac` binary to `~/.cargo/bin`. Make sure that this folder is on your PATH (this should have been part of the process of installing the Rust toolchain). Try running
```bash
uiuac --help
```
to make sure that the installation worked.

Next, return to your clone of this repository, and start the backend.
```bash
cd backend
cargo run
```

In a separate terminal, start the app.
```bash
cd frontend
cargo run
```
