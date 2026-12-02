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

When the system is started for the first time, there will automatically exist an administrator account with username `admin` and password `admin`. This account is intended to be used to set up the system's actual administrators, and then removed. If at any point there no longer exist any administrators (for example, because the only administrator account was deleted), this default `admin` account will be re-created when the backend is restarted.
