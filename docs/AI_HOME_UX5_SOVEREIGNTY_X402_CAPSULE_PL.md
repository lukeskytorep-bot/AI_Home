# AI Home — UX-5 (Fix 1 / Real Sovereignty): Portfel EVM/x402 v2 + Infura RPC oraz Zaszyfrowane Kapsuły Przetrwania i Archiwizacja

**Data:** 2026-11-28  
**Zakres:** Pełna, pozbawiona atrap implementacja warstwy suwerenności (SQLite `v22`) oraz zamknięcie uwag audytu UX-5 (F1 P2 + P3).

---

## 1. Co zostało zaimplementowane (zero atrap)

### 1.1. Prawdziwy portfel EVM (`secp256k1` + `Keccak-256`) + Infura JSON-RPC + Coinbase x402 v2
- **Kryptografia EVM (`k256` + `sha3`):**
  - `x402.wallet.configure` generuje prawdziwą parę kluczy `secp256k1` wewnątrz transakcji `BEGIN IMMEDIATE` (eliminując wyścig i osierocone klucze przy pierwszym utworzeniu), zapisuje klucz prywatny wyłącznie w systemowym Vault (`x402_eoa_*`) i wylicza prawdziwy adres Ethereum/Base w formacie **EIP-55 checksum** (ostatnie 20 bajtów `Keccak-256` z nieskompresowanego klucza publicznego).
  - Usunięto mylące etykiety „2-z-2 Multisig” i „Smart Account” — UI i dokumentacja uczciwie opisują model: **portfel EOA `secp256k1` Mieszkańca w OS Vault + lokalna polityka budżetowa i tarcza anty-iniekcyjna Doradcy egzekwowana atomowo w SQLite**.
- **Prawdziwe połączenie z Infura / Base JSON-RPC (`x402.wallet.balance`):**
  - URL RPC (np. `https://base-sepolia.infura.io/v3/<PROJECT_ID>` lub `https://base-mainnet.infura.io/v3/<PROJECT_ID>`) jest zapisywany wyłącznie w OS Vault (`x402_rpc_*`), nigdy nie trafia do publicznego widoku (`hasRpcUrl: true`).
  - `x402.wallet.balance` wykonuje realne zapytania JSON-RPC przez `reqwest`: `eth_chainId` (weryfikacja zgodności z siecią portfela), `eth_getBalance` (saldo ETH w wei) oraz `eth_call` (`balanceOf(address)` `0x70a08231...` na oficjalnym kontrakcie USDC na Base / Base Sepolia).
- **Prawdziwy protokół Coinbase x402 v2 (`x402.payment.authorize`):**
  - Walidacja `recipientAddress` (`^0x[0-9a-fA-F]{40}$`).
  - **Naprawa F1 (P2):** odczyt budżetu, sprawdzenie limitu dziennego/transakcyjnego, tarczy anty-iniekcyjnej i ogrodzenia snu/pauzy oraz `UPDATE profile_x402_wallets SET revision=?, body=? WHERE profile_id=? AND revision=?` działają w jednej atomowej transakcji **`BEGIN IMMEDIATE`**. Równoległe żądania nie mogą przekroczyć limitu dziennego (potwierdzone testem `f1_concurrent_authorizations_cannot_exceed_daily_allowance`).
  - Podpisuje prawdziwą strukturę **EIP-712 / EIP-3009 `TransferWithAuthorization`** (domain separator USDC `USD Coin` v2 dla `chainId` `8453` / `84532`, losowy 32-bajtowy `nonce`, `validAfter`, `validBefore`) z 65-bajtowym podpisem `secp256k1` (`r || s || v`, zweryfikowanym w testach przez `ecrecover`), pakowanym do oficjalnego nagłówka `PAYMENT-SIGNATURE` (base64 JSON x402 v2).
  - Opcja `executeHttp: true` wykonuje prawdziwe żądanie HTTP z nagłówkami `PAYMENT-SIGNATURE` / `X-PAYMENT` i zapisuje `httpStatus` oraz `settlementTxHash` z `PAYMENT-RESPONSE`.

### 1.2. Prawdziwa Kapsuła Przetrwania (`capsule.create`) + Szyfrowanie Argon2id/AES-256-GCM + Synchronizacja
- **Pełny przenośny eksport danych:** `capsule.create` buduje realne archiwum ZIP z pełnymi danymi profilu (rozmowy, wiadomości, czytelny `conversations.txt`, rekordy/wersje/decyzje pamięci, wiedza, wskazówki, Paszport DID, polityka autonomii, skills, MCP, metadane kont Community/Email/x402) — przy ścisłym wykluczeniu sekretów Vault i prywatnych refleksji (`vaultSecretsIncluded: false`, `privateReflectionsIncluded: false`).
- **Szyfrowanie end-to-end (`argon2` + `aes-gcm`):** podanie hasła odzyskiwania (min. 8 znaków) szyfruje archiwum przez **Argon2id + AES-256-GCM** (format binarny `AIHC1` + 16B salt + 12B nonce + ciphertext+tag → `.aihome-capsule.enc`).
- **Podpis Paszportu P-256:** jeśli profil posiada Paszport P-256, `bundleSha256` finalnego pliku kapsuły jest podpisywane jego kluczem z Vault (`signed: true`).
- **Prawdziwa synchronizacja / archiwizacja (`capsule.sync.configure`, `capsule.sync.run`):**
  - Użytkownik wybiera cel: **Folder lokalny / dysk zewnętrzny / NAS** (`local_folder` — zapis atomowy pliku kapsuły + `.manifest.json`) albo **serwer WebDAV** (`webdav` — prawdziwe `HTTP PUT` z uwierzytelnianiem Basic zapisanym w OS Vault i rejestracją `httpStatus` + `ETag`).
  - Przełącznik `allowAutonomousSync` + limit `maxSyncPerDay` + ogrodzenie snu/pauzy kontrolują, kiedy Mieszkaniec może samodzielnie wyzwolić `capsule.sync.run`.

### 1.3. Zależności `Cargo.toml` / `Cargo.lock`
- Dodano 4 audytowane crate'y z rodziny RustCrypto (z przypiętymi wersjami i odświeżonym `Cargo.lock`): `k256 = "=0.13.4"`, `sha3 = "=0.10.8"`, `aes-gcm = "=0.10.3"`, `argon2 = "=0.5.3"`.

---

## 2. Otwarte bramki zewnętrzne
- Testy na realnym Windows (WebView2, Windows Credential Manager, NTFS, żywe API),
- Żywy serwer Community 4A przez TLS,
- Rzeczywiste rozliczenie na sieci Base Sepolia / Base Mainnet z prawdziwym kluczem Infura i zewnętrznym facilitatorem x402 (w testach E2E zweryfikowano pełny cykl kryptograficzny `secp256k1` + `ecrecover` + lokalne serwery JSON-RPC, HTTP 402 i WebDAV).
