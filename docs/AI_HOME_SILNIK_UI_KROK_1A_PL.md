# AI Home — silnik i UI: krok 1A

> Raport pierwszej nakładki 1A. Poprawki po audycie i aktualna instrukcja nałożenia:
> [AI_HOME_SILNIK_UI_KROK_1A_FIX_1_PL.md](AI_HOME_SILNIK_UI_KROK_1A_FIX_1_PL.md).
> Nowa paczka FIX 1 zawiera poprzednie 1A; odbiór Windows pozostaje otwarty.

Data: 3 grudnia 2026. Baza: `bb7796158d518967c8a3c2bf9ede769e2003706e`.
Podstawa: `AI_HOME_PLAN_ULEPSZENIA_SILNIK_I_UI_v1.0_PL.md`, wersja 1.0 z 2 grudnia.

## Zakres odbioru

To pierwszy podkrok paczki 1: trwałe wejścia, pojedynczy wykonawca mieszkańca,
powrót wyników narzędzi oraz poprawki poczty i widoków, na których opiera się dalsze scalanie Domu.
Nie oznacza zamknięcia całej paczki 1 ani przebudowy wszystkich ekranów.

W bazie były już SMTP/IMAP, skrzynka zdarzeń, planista, wykonanie narzędzi i edycja konta
po stronie backendu. Zmieniono ich połączenie i uzupełniono interfejs.
Nie zmieniono wersji bazy (v22), zależności ani plików blokad.

## Co działa po zmianie

- Wiadomość człowieka na tablicy, odebrany e-mail i odebrana wiadomość A2A zapisują
  swoje zdarzenie w tej samej transakcji co dane źródłowe. Powtórzenie nie tworzy drugiego wejścia.
- Trwałe zadanie `actor_turn` zajmuje mieszkańca przed wywołaniem modelu.
  Drugi wykonawca tego samego profilu dostaje `ACTOR_BUSY`; inne wejścia można przyjmować podczas pracy.
- Przed działaniem zapisywane są wejścia i zamiar wykonania; po nim rzeczywisty ACK.
  Utrata zajęcia tury blokuje dalsze działania i publikację wyniku.
- Potwierdzane są wyłącznie wejścia pobrane na początku tury. Późniejsze pozostają w kolejce.
- Wynik ostatniego narzędzia przy limicie czterech kroków trafia do trwałej kontynuacji.
  Limit wykonawcy nie jest zapisywany jako dobrowolny sen mieszkańca.
- Wyniki wyszukiwania w tle zawierają rzeczywiste rezultaty, identyfikator zadania i tury.
  Zapis zakończenia i zdarzenia jest atomowy. Spóźniony worker nie nadpisuje stanu `uncertain`.
- Restart zachowuje przerwaną turę jako `uncertain`, wraz z zamiarem i potwierdzonymi wynikami.
  Nie uruchamia automatycznie ponownie niepewnej akcji.
- W Standard oczekujące wiadomości i wyniki budzą obsługę bez ręcznego impulsu.
  Błąd osobnej trasy Doradcy nie wstrzymuje globalnie mieszkańca na 60 sekund.
- Odbiór skonfigurowanej poczty działa w osobnej pętli planisty: przy starcie i następnie
  mniej więcej co minutę, po zakończeniu poprzedniego przeglądu kont.
  Jest niezależny od wywołania modelu i jego decyzji o odpoczynku.
- Odbiór IMAP deduplikuje wiadomości w obrębie konta na podstawie całej zapisanej historii,
  a nie tylko ostatnich 500 rekordów. Konto pokazuje czas i wynik ostatniej próby odbioru.
- Listę kont można edytować. Puste pole hasła zachowuje klucz zgodnie z dotychczasowymi
  regułami backendu; zmiana serwera może wymagać nowego klucza. Stan wyłączonego konta pozostaje zachowany.
- Oś w istniejącym Oknie na Dom odświeża wiadomości i pokazuje faktyczne potwierdzenia narzędzi.
  Odświeżanie nie kasuje szkicu. Opcjonalny błąd listy profili Experimental nie blokuje Skills w Standard.
- Nieznana lub niepoprawna decyzja JSON nie zamienia się w fikcyjny odpoczynek.
  Odrzucone argumenty narzędzia zwracają negatywne potwierdzenie.

## Granice tego podkroku

Dotychczasowy Czat ma nadal osobny silnik i widok. Test trzech wiadomości dotyczy
`home.board.post`, a nie starego `chat.send`. Nie ma jeszcze jednego wspólnego modelu spraw
dla wszystkich rozmów, pełnego nowego Domu ani kompletu rozwijanych kart z linkami do obiektów.
Dotychczasowy interfejs nie pokazuje jeszcze wszystkich korelacji zapisanych w bazie.

Odbiornik poczty jest podłączony do istniejącego planisty `Application` używanego przez
standardową ścieżkę desktop. Ścieżka desktop zarządzana przez Community host wymaga osobnego
podłączenia do jego cyklu życia i zamykania na potrzeby backupu. Ten wariant nie jest zaliczony.
Kolejne konta są sprawdzane sekwencyjnie; długi timeout jednego opóźnia następne.

Niepewne tury wymagają świadomego rozstrzygnięcia przez istniejący mechanizm triage.
Nie ma automatycznego odtworzenia efektu zewnętrznego ani obietnicy dostarczenia e-maila
do odbiorcy na podstawie samego przyjęcia przez SMTP.

Zmiana nie obejmuje etapów orientacji, rezerwacji budżetu, nowego kreatora,
nowej nawigacji, pełnego Doradcy ani inicjatywy społecznościowej z kolejnych paczek.

## Weryfikacja

Wyniki i dokładne polecenia znajdują się w `docs/evidence/engine-ui-1a/validation.json`.
Logi dołączono obok. Testy Rust uruchomiono na Linux, bez domyślnych funkcji desktop;
frontend zweryfikowano przez Vitest, TypeScript i build Vite.
Ostrzeżenie Vite o wielkości głównego bundla nie blokuje kompilacji.

Nowe testy sprawdzają m.in. trzy wiadomości podczas zablokowanego modelu,
odrzucenie równoległej tury, rzeczywiste zapisy notatek, restart i dostarczenie ostatniego ACK,
blokadę przerwanej tury, utratę zajęcia tury, atomowość/deduplikację zdarzeń,
odbiór przez planistę z lokalnego serwera IMAP oraz edycję kont i awarię opcjonalnej listy Skills.
Lokalne serwery testowe nie potwierdzają działania publicznego dostawcy SMTP/IMAP z TLS.

## Instalacja CHANGED_FILES

1. Zapisz własne zmiany w repozytorium i sprawdź bazę. Paczka jest nakładką na podany wyżej SHA.
   Przy nowszej bazie sprawdź konflikty; nie nadpisuj bez przeglądu własnych zmian.
2. Rozpakuj ZIP. Zawartość katalogu `AI_Home` skopiuj do katalogu repozytorium,
   w którym leżą `package.json` i `src-tauri`, ze zgodą na zastąpienie wymienionych plików.
   Nie twórz dodatkowego `AI_Home/AI_Home`. Nie ma plików do usunięcia.
3. Przejrzyj zmiany w GitHub Desktop, wykonaj commit i uruchom CI.
   To źródła i testy, nie gotowy instalator Windows.
4. Po zielonym CI zbuduj i uruchom aplikację według dotychczasowej instrukcji Windows.

## Odbiór Windows do wykonania

Użyj profilu testowego i kontrolowanych kont. Nie ma potrzeby przekazywania kluczy w raporcie.

| Próba | Oczekiwany wynik |
|---|---|
| Trzy krótkie wiadomości w Oknie na Dom, dwie podczas pracy modelu | Każda przyjęta raz; model otrzymuje późniejsze wejścia w następnej turze; bez ręcznego impulsu w Standard |
| Prośba o zapis konkretnej notatki, zamknięcie i ponowne uruchomienie | Treść istnieje w Biurku po restarcie, a karta opisuje rzeczywisty wynik |
| Edycja istniejącego konta bez wpisania hasła | To samo konto i zachowane uprawnienia; po ponownym odczycie nadal działa wcześniej zapisany klucz |
| Wpisanie nowego hasła aplikacji i ponowny zapis | To samo konto; hasło znika z formularza i nie pojawia się w logach |
| Wiadomość z zewnętrznej kontrolowanej skrzynki do mieszkańca | Samoczynny odbiór i jeden rekord wiadomości; odnotowany czas próby; bez uruchamiania impulsu |
| Prośba mieszkańca o wysyłkę do kontrolowanego odbiorcy | Zgodne z uprawnieniami działanie; status przyjęcia przez usługę; niezależnie potwierdzona wiadomość w skrzynce odbiorcy |
| Błędne uwierzytelnienie lub niedostępny serwer | Czytelny błąd odbioru/wysyłki, bez komunikatu sugerującego dostarczenie |
| Wymuszone zamknięcie w trakcie działania | Po restarcie zachowana niepewna tura; brak samoczynnej ponownej wysyłki |

Pełny odbiór paczki 1 pozostaje otwarty do czasu scalenia Czatu z Domem,
podłączenia wariantu Community host oraz prób z prawdziwym modelem i pocztą na Windows.

## Następny podkrok

Krok 1B: wspólna ścieżka wiadomości Czatu i Domu z trwałym identyfikatorem sprawy,
odpowiedzią w tej samej osi oraz otwieraniem rzeczywistego wyniku notatki/wyszukiwania.
Do tego integracja odbiornika z cyklem życia Community host i domknięcie powyższego odbioru.
Kreator, orientacja i całościowe przeprojektowanie UI pozostają później, zgodnie z planem.
