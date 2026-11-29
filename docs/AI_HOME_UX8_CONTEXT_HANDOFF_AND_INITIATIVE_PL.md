# AI Home — UX-8: Strażnik Kontekstu, Pre-Compaction Memory Flush (`DAILY-YYYY-MM-DD.md`) i Samodzielny Rytm Inicjatywy

**Data:** 2026-11-29  
**Zakres:** Krok 8 (domknięcie planu `AI_HOME_REDESIGN_PLAN.md` v4.0) — połączenie najlepszych lekkich wzorców open-source (Pre-Compaction Flush + pliki dzienne z OpenClaw, oddzielenie ciszy/snu z Letta) bez komplikowania architektury AI Home.

---

## 1. Co zostało zaimplementowane

### 1.1. Kontrakt IPC `contracts/session_handoff.ipc.json` (5 komend) i moduł `src-tauri/src/session_handoff.rs`
- `session.context.status` — monitoruje zapełnienie okna kontekstowego (szacowane tokeny z wiadomości bieżącej rozmowy + aktywna pamięć względem `contextTokens` modelu, progi `healthy` < 75%, `warning` 75–84%, `handoff_required` >= 85%) oraz zwraca flagę `selfInitiativeEnabled`.
- `session.handoff.create` — wykonuje **Pre-Compaction Memory Flush** w transakcji `BEGIN IMMEDIATE`:
  - zapisuje trwały **Pakiet Przekazania Sesji** (`profile_session_handoffs`) z bieżącym zadaniem, wykonanymi krokami, otwartymi pytaniami i następnym krokiem (zero sekretów z Vault, zero prywatnych refleksji),
  - automatycznie dopisuje czytelny wpis Markdown do pliku dziennego **`DAILY-YYYY-MM-DD.md`** na izolowanym Biurku Mieszkańca (`home_desk/<profile_id>/`),
  - zwraca gotowy `continuationPrompt` do wstrzyknięcia w nowej sesji, aby praca nigdy nie została przerwana w połowie ważnego zadania.
- `session.handoff.list` — historia zapisanych przekazań sesji.
- `home.initiative.get` / `home.initiative.set` — konfiguracja **Samodzielnego Rytmu Inicjatywy** (`profile_home_initiative`, domyślnie `false` dla poszanowania niezmiennika cichego startu Standard; 1-klikowe włączenie w *Oknie na Dom*).

### 1.2. Rozbudowany List Powitalny (`home.welcome.get`) i Okno na Dom (`HomeWindowPanel.tsx`)
- List Powitalny (PL i EN) zawiera teraz wyraźną sekcję **„Twoja Inicjatywa (Nie czekaj na człowieka)”** oraz instrukcję korzystania ze Strażnika Kontekstu i `session.handoff.create`.
- W `HomeWindowPanel.tsx` dodano dyskretny przełącznik **`Samodzielny rytm`**, pigułkę **`Kontekst: X%`** oraz 4. zakładkę **`Ciągłość i Handoff`**.
