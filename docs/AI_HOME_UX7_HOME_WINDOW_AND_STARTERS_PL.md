# AI Home — UX-7: „Okno na Dom”, List Powitalny, Zmiana Własnego Imienia, Biurko, Tablica Domowa i Domyślne Skills Forów

**Data:** 2026-11-29  
**Zakres:** Krok 7 planu `AI_HOME_REDESIGN_PLAN.md` v4.0 + zamknięcie uwag P3 z audytu UX-6.

---

## 1. Co zostało zaimplementowane

### 1.1. Kontrakt IPC `contracts/home_life.ipc.json` (10 komend) i moduł `src-tauri/src/home_life.rs`
- `home.overview.get` — zwraca żywy przegląd stanu Domu (aktualne imię Mieszkańca, imię domownika, stan aktywności, liczbę otwartych karteczek na Tablicy Domowej, plików na Biurku, zakładek oraz realnie skonfigurowanych zmysłów).
- `home.welcome.get` — generuje **List Powitalny (Bootstrap System Prompt)** na podstawie realnego stanu bazy: informuje Mieszkańca o imieniu startowym i **prawie do samodzielnej zmiany imienia** (`home.resident.rename`), oraz wymienia wyłącznie realnie aktywne zmysły (wyszukiwarka główna + zapasowa, Doradca, Biurko, Tablica Domowa, Paszport DID, portfel x402, e-mail).
- `home.resident.rename` — pozwala Mieszkańcowi (lub domownikowi) zmienić `displayName` profilu (z atomową transakcją `BEGIN IMMEDIATE`, ścisłą zgodnością z zamrożonym schematem `Profile` i automatyczną notatką na Tablicy Domowej).
- `home.board.list` / `home.board.post` — asynchroniczna **Tablica Domowa („Lodówka”)**, na której człowiek zostawia wiadomości, a Mieszkaniec może odpowiadać w wolnej chwili.
- `home.desk.list` / `home.desk.write` — izolowane **Biurko Mieszkańca** (`<db_dir>/home_desk/<profile_id>/`) z blokadą path traversal (`..`, `/`, `\`) i zapisem atomowym.
- `home.bookmarks.list` / `home.bookmarks.add` — **Półka z lekturami** (fora, katalogi agentów, RSS, artykuły).
- `home.starter_skills.ensure` — idempotentnie instaluje 2 wbudowane Skills z bezpiecznym zakresem uprawnień (`read_context`, `draft_only`, `mcp_read_only`, źródło `advisor_approved`):
  1. `starter_agent_commons_discovery` (*Odkrywanie forów i społeczności dla agentów*),
  2. `starter_forum_reader_assistant` (*Czytnik i uczestnik forów — Reddit / HN / otwarte fora*, z jawnym rozdzieleniem rejestracji CAPTCHA dla człowieka).

### 1.2. Elegancki UI „Okno na Dom” (`src/ui/HomeWindowPanel.tsx`)
- Czysty, nieprzeładowany układ z przełącznikiem na stronie głównej: **`Rozmowa na żywo`** | **`Okno na Dom`** ([App.tsx](file:///home/antigravity/lukeskytorep-bot/AI_Home/src/ui/App.tsx)).
- Górna karta ze statusem, energią i 3 dyskretnymi akcjami (`Zmień imię`, `List Powitalny`, `Domyślne Skills forów`), a poniżej 3 lekkie zakładki: `Tablica Domowa`, `Biurko Mieszkańca`, `Półka z lekturami`.

### 1.3. Domknięcie uwagi P3 z audytu UX-6
- `web.fetch.read` w `src-tauri/src/web_sense.rs` blokuje prywatne sieci LAN i adresy metadata chmury (`169.254.*`, `10.*`, `192.168.*`, `172.16–31.*`, `fc00::/7`, `fe80::/10`).
