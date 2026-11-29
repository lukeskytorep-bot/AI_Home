# AI Home — UX-6: Wbudowana Wyszukiwarka (Główna + Zapasowa) z `? Pomoc`, Czytnik Stron, Budżet Energii API (Dzień/Tydzień/Miesiąc) i Licencje

**Data:** 2026-11-29  
**Zakres:** Krok 6 planu `AI_HOME_REDESIGN_PLAN.md` v4.0 — natywna wyszukiwarka i czytnik stron w Rust (`web_sense.rs`), kreator startowy z obowiązkowym zmysłem wyszukiwania, modalem `? Pomoc` i opcjonalną szufladą budżetu energii API (Dzień / Tydzień / Miesiąc w tokenach i USD) oraz pełna atrybucja open-source (`THIRD_PARTY_NOTICES.md`).

---

## 1. Co zostało zaimplementowane

### 1.1. Kontrakt IPC `contracts/web_sense.ipc.json` (7 komend) i moduł `src-tauri/src/web_sense.rs`
- `web.search.get` / `web.search.configure` — zapisuje konfigurację **głównej** (obowiązkowej) oraz **zapasowej** (opcjonalnej) wyszukiwarki:
  - Obsługiwani dostawcy: `searxng_local` (darmowa lokalna bez klucza), `google_grounding` (Gemini Search Grounding), `brave_search` (\$5 darmowego kredytu/mies.), `openrouter_search` (`:online` / web plugin), `venice_search` (`enable_web_search`), `tavily_search`.
  - Klucze API wyszukiwarek są zapisywane wyłącznie w systemowym `OS Vault` (`wsearch_pri_*`, `wsearch_fb_*`), a konfiguracja odbywa się w transakcji `BEGIN IMMEDIATE`.
- `web.search.query` — wykonuje prawdziwe zapytanie HTTP do głównej wyszukiwarki, a w razie błędu sieci/limitu **automatycznie przełącza się na wyszukiwarkę zapasową** (`usedFallback: true`). Wyniki są weryfikowane przez tarczę anty-iniekcyjną Doradcy (`shieldStatus`: `clean` | `quarantined`).
- `web.fetch.read` — wbudowany lekki czytnik stron WWW dla Mieszkańca: pobiera stronę HTTP/HTTPS, wycina skrypty/style/znaczniki HTML (`extract_readable_html`), wyciąga tytuł, czysty tekst i linki oraz przepuszcza treść przez tarczę anty-iniekcyjną Doradcy.
- `budget.energy.get` / `budget.energy.configure` / `budget.energy.record` — śledzenie **dziennego, tygodniowego (ISO week) i miesięcznego budżetu energii API** (zarówno w **tokenach**, jak i w **centach USD**), z automatycznym rolowaniem okien czasowych, wyliczaniem procentu pozostałej energii (`dailyRemainingPct`, `weeklyRemainingPct`, `monthlyRemainingPct`) oraz zapisem imienia człowieka (`humanName`) i przełącznika Doradcy (`advisorEnabled`).

### 1.2. Kreator Pierwszego Uruchomienia (`src/ui/FirstConversation.tsx`) i Panel Zmysłów (`src/ui/WebSearchPanel.tsx`)
- **Obowiązkowy Zmysł Wyszukiwania:** kreator wymaga wyboru głównej wyszukiwarki (oraz klucza API, jeśli wybrano dostawcę wymagającego klucza) przed odblokowaniem przycisku startu.
- **Przycisk `? Pomoc i skąd wziąć klucze` (`SearchHelpModal`):** wyjaśnia, dlaczego bez wyszukiwarki agent staje się ślepym czatbotem, i prezentuje aktualną (2026) ściągawkę dla Google AI Studio, Brave Search, OpenRouter, Venice AI, SearXNG i Tavily.
- **Elegancka, zwinięta szuflada opcji zaawansowanych w kreatorze:** pozwala opcjonalnie podać imię człowieka, włączyć/wyłączyć Doradcę, ustawić zapasową wyszukiwarkę oraz limity tokenów i USD na dzień, tydzień i miesiąc — bez przeładowania głównego widoku.
- **Karta Budżetu Energii w `Settings → Autonomia i Doradca` (`src/ui/AutonomyAdvisorPanel.tsx`)** oraz pełny panel wyszukiwarki i czytnika stron w `Settings → Zmysły i MCP` (`src/ui/WebSearchPanel.tsx`).

### 1.3. Licencje i podziękowania (`THIRD_PARTY_NOTICES.md` + `DiagnosticsPanel.tsx`)
- Utworzono plik [THIRD_PARTY_NOTICES.md](file:///home/antigravity/lukeskytorep-bot/AI_Home/THIRD_PARTY_NOTICES.md) dokumentujący wszystkie pakiety open-source (Tauri, React, Vite, Tokio, SQLx, Reqwest, Keyring, RustCrypto `p256`/`k256`/`sha2`/`sha3`/`aes-gcm`/`argon2`) oraz czyste implementacje otwartych specyfikacji (MCP, Coinbase x402 v2, ERC-3009, WebDAV).
- Dodano informację o licencjach i otwartych protokołach w sekcji *O AI Home* (`DiagnosticsPanel.tsx`).
