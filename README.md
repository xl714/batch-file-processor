# batch-file-processor
Set an input dir, an output dir, and a command line, for each file in input dir, it will execute the command line and output the resuilt in corresponding file in output dir 

### Test env:

```bash
cd /projects/egui/batch-file-processor/
rustc --version
# rustc 1.91.1 (ed61e7d7e 2025-11-07)
cargo --version
# cargo 1.91.1 (ea2d97820 2025-10-10)
rustup toolchain list
# stable-x86_64-unknown-linux-gnu (active, default)
rustup component list --installed
# cargo-x86_64-unknown-linux-gnu
# clippy-x86_64-unknown-linux-gnu
# rust-docs-x86_64-unknown-linux-gnu
# rust-std-x86_64-unknown-linux-gnu
# rustc-x86_64-unknown-linux-gnu
# rustfmt-x86_64-unknown-linux-gnu
```

### Install rust if not there

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
Follow the on-screen instructions (option 1, "proceed with installation", is usually fine). After it's done, you'll need to configure your current shell by running:
```bash
source "$HOME/.cargo/env"
(You may need to restart your terminal for the change to take full effect).

#### 2. Install Build Dependencies

`egui` (the UI library) needs some system libraries to build its window. On Linux Mint (which is based on Ubuntu/Debian), you can install them with:

```bash
sudo apt-get update
sudo apt-get install -y libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libgtk-3-dev libclang-dev
```


#### 3. Set Up and Run the Project

1.  Create a new folder for the project, let's call it `batch-processor`.
2.  Inside that folder, create a `src` folder.
3.  Save the files I provided:
    * Save the first file as `batch-processor/Cargo.toml`.
    * Save the second file as `batch-processor/.gitignore`.
    * Save the third file as `batch-processor/src/main.rs`.
    * Save the fourth file as `batch-processor/src/processor.rs`.

Your final project structure should look like this:
```bash
batch-processor/
├── .gitignore
├── Cargo.toml
└── src/
    ├── main.rs
    └── processor.rs
```

4.  Navigate into the project folder in your terminal:
    ```bash
    cd path/to/batch-processor
    ```
    
5.  Run the application!
    ```bash
    cargo run --release
    ```
        The first time you run this, Cargo will download all the dependencies (eframe, tokio, etc.) and build the project. This might take a few minutes. The `--release` flag builds an optimized version, which will run much faster.

Subsequent runs will be much quicker. You'll see the UI window pop up, ready for you to select your directories and enter your command!
