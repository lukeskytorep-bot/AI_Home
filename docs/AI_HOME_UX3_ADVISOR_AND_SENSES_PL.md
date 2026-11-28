# AI Home — Paczka UX-3: Duet Rezydent + Doradca (Advisor), Autonomiczna Kuźnia Skills, Katalog Zmysłów 1-kliknięciem + Zamknięcie P3-1/P3-2

**Data:** 2026-11-28  
**Zakres:** Krok 3 z planu przebudowy (`v3.1` — nazewnictwo **Doradca / Advisor**) oraz zamknięcie obu obserwacji P3 (`P3-1`, `P3-2`) z audytu Paczki UX-2.

## Zrealizowane zmiany

1. **Zamknięcie uwag P3 z Audytu UX-2:**
   - **`P3-1`:** W [`src/ui/AutonomousWorkspace.tsx`](../src/ui/AutonomousWorkspace.tsx) pasek obecności `.presence-banner` rozróżnia teraz aktywny sen `event_only` (*„Odpoczywa (oczekuje na zdarzenie)”*) oraz sprawdza, czy `Date.parse(nextWakeAt) > Date.now()` dla trybu `deadline`.
   - **`P3-2`:** W [`src/ui/NotesWorkspace.tsx`](../src/ui/NotesWorkspace.tsx) Księga Tożsamości obsługuje wiele instancji autonomicznych i pokazuje selektor instancji, gdy istnieje więcej niż jedna.
2. **Natywny Doradca i Autonomiczna Kuźnia Skills (`skills.advisor.review`, parytet `90/90`):**
   - Rozszerzono [`contracts/skills.ipc.json`](../contracts/skills.ipc.json), routing w [`src-tauri/src/application.rs`](../src-tauri/src/application.rs) oraz [`src-tauri/src/skills.rs`](../src-tauri/src/skills.rs) o komendę `skills.advisor.review` z pełną idempotencją `receipts`.
   - **Tarcza Anty-Manipulacyjna i audyt Doradcy:** odrzuca próby *prompt injection* i wycieku sekretów/prywatnych refleksji (`verdict: "rejected"`), sprawdza jasność instrukcji i granice uprawnień (`needs_revision`), a dla mutacji egzekwuje barierę trybu Autonomous.
   - **Automatyczna aktywacja w trybie `autonomous_advisor`:** po pozytywnej recenzji Doradcy Skill zapisuje się jako `source: "advisor_approved"`, `enabled: true` wraz z trwałym śladem `advisorReview` — bez naruszania twardego inwariantu `No Self-Grant` dla zewnętrznych importów (`source: "imported"`).
   - Nowy test integracyjny w [`src-tauri/tests/skills.rs`](../src-tauri/tests/skills.rs) (`3/3`).
3. **Zakładka `Autonomia i Doradca` w Ustawieniach ([`src/ui/AutonomyAdvisorPanel.tsx`](../src/ui/AutonomyAdvisorPanel.tsx), [`src/ui/App.tsx`](../src/ui/App.tsx)):**
   - Wybór 3 poziomów autonomii (*Na wezwanie*, *Partner z inicjatywą*, *Swobodna Autonomia z Doradcą*), konfiguracja dozwolonej puli uprawnień oraz interaktywna Kuźnia Skills z raportem Doradcy.
4. **Katalog Zmysłów Sieciowych 1-kliknięciem ([`src/ui/McpPanel.tsx`](../src/ui/McpPanel.tsx)):**
   - Gotowe kafelki presetów (Brave Web Search, Tavily Research Search, lokalny SearXNG, Web & RSS Reader) wypełniające formularz MCP jednym kliknięciem (domyślnie tylko do odczytu).
