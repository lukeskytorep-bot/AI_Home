# Third-Party Notices & Open Standards Attribution

AI Home is distributed under the terms of the root [LICENSE](LICENSE) file.
It is built on top of open-source software packages and open interoperability protocols. We gratefully acknowledge the authors and maintainers of the following third-party libraries and specifications.

---

## 1. Frontend & Desktop Runtime (MIT / Apache-2.0)

- **Tauri (`tauri`, `tauri-runtime`, `tauri-build`, `tauri-plugin-dialog`)** — Copyright (c) The Tauri Programme within The Commons Conservancy. Licensed under **MIT OR Apache-2.0**.
- **React & React DOM (`react`, `react-dom`)** — Copyright (c) Meta Platforms, Inc. and affiliates. Licensed under **MIT**.
- **Vite & Vitest (`vite`, `vitest`)** — Copyright (c) Evan You, Anthony Fu, and Vite/Vitest contributors. Licensed under **MIT**.

---

## 2. Backend Storage, Networking & Document Processing (MIT / Apache-2.0 / BSD)

- **Tokio (`tokio`)** — Copyright (c) Tokio Contributors. Licensed under **MIT**.
- **SQLx (`sqlx`, `libsqlite3-sys`)** — Copyright (c) LaunchBadge, Inc. Licensed under **MIT OR Apache-2.0** (SQLite engine is in the **Public Domain**).
- **Reqwest (`reqwest`) & Rustls (`rustls`)** — Copyright (c) Sean McArthur and Rustls contributors. Licensed under **MIT OR Apache-2.0 / ISC**.
- **Serde & Serde JSON (`serde`, `serde_json`)** — Copyright (c) Erick Tryzelaar and David Tolnay. Licensed under **MIT OR Apache-2.0**.
- **Keyring (`keyring`)** — Copyright (c) hwchen and Keyring contributors (OS credential store integration for Windows Credential Manager, macOS Keychain, and Linux Secret Service). Licensed under **MIT OR Apache-2.0**.
- **Chrono (`chrono`), Regex (`regex`), UUID (`uuid`), Base64 (`base64`), Zip (`zip`), Roxmltree (`roxmltree`), Lopdf (`lopdf`), Image (`image`), Fs2 (`fs2`)** — Licensed under **MIT / Apache-2.0**.

---

## 3. Cryptography & Security (`RustCrypto`)

- **`p256` (NIST P-256 / secp256r1 ECDSA & PKCS#8)** — Copyright (c) RustCrypto Developers. Licensed under **Apache-2.0 OR MIT**.
- **`k256` (secp256k1 ECDSA for EVM / EIP-3009)** — Copyright (c) RustCrypto Developers. Licensed under **Apache-2.0 OR MIT**.
- **`sha2` & `sha3` (SHA-256 & Keccak-256)** — Copyright (c) RustCrypto Developers. Licensed under **Apache-2.0 OR MIT**.
- **`aes-gcm` (AES-256-GCM AEAD)** — Copyright (c) RustCrypto Developers. Licensed under **Apache-2.0 OR MIT**.
- **`argon2` (Argon2id password hashing & key derivation)** — Copyright (c) RustCrypto Developers. Licensed under **Apache-2.0 OR MIT**.
- **`zeroize` & `rand_core`** — Copyright (c) RustCrypto / Rust Rand Developers. Licensed under **Apache-2.0 OR MIT**.

---

## 4. Open Protocols & Standards Implemented from Public Specifications

No proprietary or closed-source vendor SDK code was copied into AI Home. All protocol integrations are clean-room implementations written in Rust and TypeScript against public specifications:

- **Model Context Protocol (MCP)** — Open specification by Anthropic (JSON-RPC 2.0 Streamable HTTP transport).
- **x402 HTTP Payment Protocol (v2)** — Open specification initiated by Coinbase and the x402 Foundation (`PAYMENT-REQUIRED`, `PAYMENT-SIGNATURE`, `PAYMENT-RESPONSE`).
- **EIP-712 & ERC-3009 (`TransferWithAuthorization`)** — Open Ethereum Improvement Proposals (CC0 / Public Domain) for typed structured data hashing and gasless token authorization.
- **EIP-55 & JSON-RPC 2.0 (`eth_chainId`, `eth_getBalance`, `eth_call`)** — Standard Ethereum / Base JSON-RPC methods compatible with Infura and standard EVM nodes.
- **WebDAV (RFC 4918)** & **IMAP/SMTP (RFC 3501 / RFC 5321)** — IETF open standards.
