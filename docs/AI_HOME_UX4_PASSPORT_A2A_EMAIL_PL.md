# AI Home — Paczka UX-4: Trwała Polityka Autonomii (SQLite v21), Paszport Kryptograficzny (DID / P-256), Dyplomacja A2A i Zmysł E-mail

**Data:** 2026-11-28  
**Zakres:** Krok 4 z planu przebudowy (`v3.1`) oraz zamknięcie uwagi architektonicznej `P3-1` z audytu `UX-3`.

## Zrealizowane zmiany

1. **Zamknięcie `P3-1` z Audytu UX-3 — trwała Polityka Autonomii w SQLite (`v21`):**
   - Dodano tabelę `profile_autonomy_policies` w [`src-tauri/src/persistence.rs`](../src-tauri/src/persistence.rs) (`CURRENT_SCHEMA = 21`) i komendy `skills.autonomy.policy.get` / `skills.autonomy.policy.set` w [`contracts/skills.ipc.json`](../contracts/skills.ipc.json) oraz [`src-tauri/src/skills.rs`](../src-tauri/src/skills.rs).
   - [`src/ui/AutonomyAdvisorPanel.tsx`](../src/ui/AutonomyAdvisorPanel.tsx) odczytuje i zapisuje politykę autonomii bezpośrednio w SQLite (wchodzi do backupu i jest czyszczona przy `profile.delete.permanent`).
2. **Nowy moduł [`src-tauri/src/channels.rs`](../src-tauri/src/channels.rs) i kontrakt [`contracts/channels.ipc.json`](../contracts/channels.ipc.json) (parytet komend `100/100`):**
   - **Paszport Kryptograficzny (`passport.get`, `passport.create`):** generacja klucza ECDSA P-256 (klucz prywatny wyłącznie w `OS Vault`, nigdy w SQLite ani DTO) i przenośny identyfikator `did:key:aihome-p256-…`.
   - **Dyplomacja i Barter A2A (`a2a.message.list`, `a2a.message.send`, `a2a.message.receive`):** podpisywanie P-256 wiadomości wychodzących (z blokadą Tarczy Doradcy przeciw wyciekom sekretów/prywatnych refleksji i barierą snu/pauzy AI) oraz kryptograficzna weryfikacja podpisu P-256 + kwarantanna *prompt injection* dla wiadomości przychodzących.
   - **Zmysł E-mail (`email.account.list`, `email.account.save`, `email.account.delete`):** izolowana per profil konfiguracja IMAP/SMTP z hasłem aplikacji wyłącznie w `OS Vault`, domyślnie `allowSend: false` i uczciwym `onlineStatusKnown: false`.
   - Wszystkie 4 nowe tabele `v21` wpięte w [`src-tauri/src/profile_deletion.rs`](../src-tauri/src/profile_deletion.rs), a wszystkie mutujące komendy objęte strażnikiem `restore_pending_for_store` w [`src-tauri/src/application.rs`](../src-tauri/src/application.rs).
3. **UI i testy:**
   - Nowy panel [`src/ui/ChannelsPanel.tsx`](../src/ui/ChannelsPanel.tsx) osadzony w [`src/ui/CommunityWorkspace.tsx`](../src/ui/CommunityWorkspace.tsx), pełny parytet PL/EN w `en.json`/`pl.json`.
   - Nowy test integracyjny Rust [`src-tauri/tests/channels.rs`](../src-tauri/tests/channels.rs) (`2/2`) + rozszerzone testy UI [`tests/ux1-unified-home.test.tsx`](../tests/ux1-unified-home.test.tsx).

## Poprawki z Audytu UX-4 (`UX-4 Fix 1`) i uwagi przejrzystości

- **`F1 (P2)` zamknięte:** `a2a.message.receive` wylicza teraz oczekiwany `did:key:aihome-p256-<sha256(spki)[..32]>` bezpośrednio z przysłanego klucza publicznego i odrzuca weryfikację (`signatureVerified: false`), jeśli `senderDid` nie zgadza się z kluczem (pokryte testem negatywnym w `channels.rs`).
- **`F2 (P2)` zamknięte:** klucze haseł e-mail w `Vault` są izolowane per profil, `accountId`, rewizja i żądanie (`email_pass_<prof>_<acc>_r<rev>_<req>`), co umożliwia rotację haseł, ponowne założenie konta po usunięciu oraz identyczne `accountId` między profilami; zmiana `imapHost` bez podania nowego hasła zeruje `hasCredential` (pokryte testem w `channels.rs`).
- **Jawne granice (P3):**
  - `Vault` (`write_new`) jest magazynem bez operacji kasowania — po usunięciu konta/profilu wpisy z SQLite znikają, natomiast osierocony wpis w systemowym pęku kluczy pozostaje niedostępny (związany ze skasowanym zakresem).
  - Tarcza Doradcy działa jako deterministyczna pierwsza warstwa filtru regułowego (pre-filter), nie zastępując semantycznego audytu ani zdrowego rozsądku.
  - Bariera snu/pauzy w `a2a.message.send` wstrzymuje wysyłkę A2A również wtedy, gdy Rezydent aktywnie odpoczywa.

