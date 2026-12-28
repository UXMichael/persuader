# A hook as a WebAssembly component

This extension replaces keys in the results of tools. Its hook has no access to files, programs or the network.

```sh
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/redact_wasm.wasm extension/redact.wasm
persuader            # then: /extensions install <path of the folder `extension`>
```

For an extension of your own, copy this folder and [`hook.wit`](../../wit/hook.wit), and change the `path` in
`src/lib.rs`. What the hook gets and may answer is in the [README of persuader](../../../../README.md#hooks).
