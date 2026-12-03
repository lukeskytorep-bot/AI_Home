# AI Home — 1B: wspólny kontekst i odczyt pamięci

> Raport pierwotnego 1B. Aktualne poprawki zapisu notatek, wycofania odczytów i otwierania
> dużego archiwum opisuje [1B FIX 1](AI_HOME_SILNIK_UI_KROK_1B_FIX_1_PL.md).
> W szczególności znany wpis jest już otwierany bez skanu ograniczonego limitem wyszukiwania.

Data: 3 grudnia 2026. Plan wykonawczy: `AI_HOME_PLAN_ULEPSZENIA_SILNIK_I_UI_v1.2_PL.md`.
Baza publiczna: `fc9dcc61902e9a4fb7f369c6949b9d4033b291dd` (`1A`).
Sprawdzono zgodność bajtów tej bazy z poprzednią nakładką 1A FIX 1.

## Rezultat

Mieszkaniec otrzymuje wspólny kontekst tożsamości, pracy i pamięci na ścieżkach Czatu,
inicjatywy Domu oraz operacyjnych wywołań Experimental. Może wykonać wyszukiwanie i otworzyć
źródło; wynik wraca do następnego wywołania tego samego modelu. Domyślnie otwiera się Dom,
którego oś pokazuje również ostatnie wiadomości Czatu i pozwala otworzyć źródło.
Dotychczasowy widok rozmów i załączników pozostaje dostępny.

To wspólny kontekst i kontrakt odczytu nad istniejącymi adapterami wykonania.
Nie zastąpiono silnika załączników, wersjonowania pamięci ani Experimental jednym nowym silnikiem.
Nie zmieniono wersji SQLite v22 ani zależności i lockfile.

## Kontekst i jedna sprawa Domu

- Stabilny `caseId` identyfikuje sprawę Domu danego profilu. Nie zależy od modelu ani restartu.
  W tym kroku jest **jedna sprawa Domu na profil**. Zachowano oryginalne `conversationId`
  rozmów jako wskazanie pochodzenia; ich historii i załączników nie scalono fizycznie w jedną tabelę.
  Osobne własne sprawy i wybór następnej sprawy przez mieszkańca należą do paczki 2.
- Tożsamość pochodzi z profilu. Krótki kontekst zawiera ostatnie źródła, wyniki narzędzi,
  pracę oczekującą lub niepewną, cele, liczbę nieprzeczytanych wejść i rzeczywisty plan powrotu.
- Dziennik jest odtwarzany z trwałych wiadomości i potwierdzeń wykonania. Nie wymaga,
  żeby model wcześniej sam opisał swoją pracę. Wypowiedź ma stan `statement`;
  jej treść nie jest dowodem wykonania działania.
- Jedna aktywna wersja dotychczasowej, zatwierdzonej pamięci roboczej jest dostępna ze wskazaniem źródła.
  Na Czacie jej pełna treść nadal trafia do istniejącego bloku Working Context dokładnie raz.
  Wspólny kontekst nie wkleja jej ponownie.
- Brak aktywnej pamięci jest jawny. W tym kroku nie powstaje jeszcze nowa synteza długotrwała
  aktywowana przez Dreaming; przygotowany odczyt wersji nie jest odbiorem konsolidacji z paczki 2.
- Zapisany kontekst przyjętego Czatu zostaje w `chat_runs.residentContext` razem z pomiarem narzutu.
  Nie jest rekonstruowany później z wypowiedzi modelu.

## Odczyt pamięci i archiwum

W stałej instrukcji każdego obsługiwanego wywołania mieszkańca są dwa rzeczywiste działania JSON:

```json
{"decision":"memory_search","query":"temat","date":"2026-12-02","kind":"note"}
```

```json
{"decision":"memory_read","sourceId":"identyfikator z wyniku wyszukania"}
```

Data i rodzaj są opcjonalne. Zapytanie może być puste przy wyszukiwaniu według dnia.
Daty dziennika interpretowane są według zapisanego znacznika UTC.
Archiwum obejmuje rozmowy, tablicę, rzeczywiste wyniki narzędzi, zadania, cele, pocztę,
A2A, pliki Biurka i zatwierdzone wersje aktywnych rekordów pamięci.
Nie udostępnia wyłączonego rekordu pamięci ani prywatnych tabel refleksji jako zwykłego źródła.
Skryba i Doradca nie otrzymują automatycznie nowego prywatnego kontekstu Primary.

Wyniki zawierają datę, rodzaj, fragment, identyfikator źródła i hash treści. Brak trafień
jest udanym wynikiem z licznikiem zero; błąd odczytu jest odrębnym, negatywnym wynikiem.
Odczyt i filtr sprawy są ograniczone do właściwego profilu.
Dotychczasowa walidacja zatwierdzenia pamięci sprawdza także decyzję i operację źródłową.
Treści źródeł są danymi, bez uprawnienia do zmiany zasad lub zgód.

Przy obecnych adapterach używany jest jawny protokół JSON; ten krok nie deklaruje
potwierdzonego wsparcia natywnych tool calls u wszystkich dostawców.

## Pętle, budżet i wznowienie

- Czat przyjmuje wynik odczytu do tej samej pętli z zachowaniem dotychczasowej anulacji,
  walidacji źródeł i limitów fizycznych wywołań. JSON żądania odczytu nie staje się końcową wiadomością.
- Inicjatywa zwraca wynik w `turnAcks`, a przy granicy tury korzysta z kontynuacji z 1A.
- Operacyjne wywołania Experimental oraz generator Reflection/Dream mają wspólną, ograniczoną
  pętlę odczytu. Do czterech wywołań fizycznych dzieli ten sam termin 30 s; dodatkowe próby
  i wywołania po narzędziu są przed wysłaniem rozliczane w istniejącym limicie dziennym.
  Wyczerpanie limitu nie tworzy fikcyjnej decyzji o odpoczynku.
- Primary w istniejącej procedurze zatwierdzania pamięci też może odczytać źródło.
  Korzysta z budżetu całej operacji; odczyt nie stanowi zatwierdzenia kandydatury.
- Zajęta lub nieuzgodniona tura Domu blokuje równoległą nową rozmowę. Aktywna rozmowa
  lub aktualizacja pamięci blokuje rozpoczęcie inicjatywy. Nowe wejścia na osi nadal trafiają do kolejki.
- Narzut wspólnego kontekstu jest uwzględniany przed wywołaniem, także z obrazami i stanem replay.
  W małym oknie można skrócić wyłącznie renderowany checkpoint, z jawnym oznaczeniem.
  Pełny checkpoint, surowe wiadomości i źródła pozostają zachowane.
- Automatyczne aktywowanie syntezy Dreaming, rozdzielenie wszystkich budżetów inicjatywy
  i rozmowy oraz cztery decyzje o następnej turze są dalszą pracą według planu 1.2.

## Notatki i oś

Udany zapis Biurka utrwala treść wersji razem z receipt. Od tej wersji aplikacji kolejne zapisy
tego samego pliku nie usuwają poprzedniej potwierdzonej treści z archiwum.
Wynik zapisu zawiera odnośnik do konkretnej wersji, więc starsza karta nie otwiera przypadkiem
nowszej treści. Dla wcześniejszych plików dostępna jest ich aktualna zawartość;
nie tworzymy nieistniejącej historii sprzed tego kroku.

Oś pokazuje ostatnie wpisy Czatu oraz źródła wyników wyszukiwania pamięci. Otwarcie źródła
nie wymaga przejścia do technicznych logów. Pole wiadomości pozostaje dostępne również
podczas ręcznie uruchomionej pracy modelu. Sam zapis nie kasuje tekstu dopisanego w międzyczasie.
Pełna przebudowa nawigacji, filtrów i ekranów pozostaje paczką 3.

## Granice obecnej implementacji

Kontekst wspólny ma limit 24 000 bajtów; Czat dobiera do 4096 bajtów dodatku, z zachowaniem
pełnego istniejącego bloku Working Context. Pętle kontrolują także całkowity budżet danej trasy.
Wyszukiwanie jest leksykalne, maksymalnie 10 trafień; odczyt przekazuje do 8000 znaków z oznaczeniem skrótu.
Skan archiwum ma ograniczenia wielkości i liczby rekordów; przekroczenie zwraca jawny błąd,
zamiast sugerować pustą lub kompletną listę trafień. Obecny limit danych skanu wynosi 16 MiB.
Duże archiwa będą wymagać indeksu lub strumieniowego wyszukiwania.

Żądanie otwarcia źródła nadal korzysta z ograniczonego skanu. Kopie wersji zwiększają rozmiar bazy.
Restart nie odtwarza brakujących dawnych wersji plików, a niepewne skutki zewnętrzne nadal wymagają uzgodnienia.
Nie dodano integracji odbiornika poczty z zarządzanym Community host — pozostaje wcześniejszą otwartą pracą.

## Weryfikacja i nałożenie

Dokładne wyniki i polecenia: `docs/evidence/engine-ui-1b/validation.json`; obok są logi.
Testy lokalne sprawdzają rzeczywiste żądania HTTP do kontrolowanych dostawców,
powrót wyników odczytu, restart, starszą notatkę, izolację profili i naliczanie limitu.
Zachowano testy dokumentów, obrazów, pamięci, anulacji i ciągłości rozmowy.
Test progu checkpointu został skalibrowany o zmierzony narzut nowego kontekstu;
test pomiaru pamięci liczy osobno ten narzut i pełny blok Working Context.

1. Zapisz własne zmiany. Sprawdź bazę `fc9dcc6` zawierającą 1A FIX 1.
2. Rozpakuj `AI_HOME_SILNIK_UI_KROK_1B_CHANGED_FILES.zip`. Skopiuj **zawartość** katalogu
   `AI_Home` do repozytorium i zastąp wymienione pliki. Nie ma usunięć.
3. Przejrzyj zmiany w GitHub Desktop, zrób commit i uruchom CI.
4. Wykonaj odbiór Windows: czysta instalacja oraz aktualizacja istniejącego domu.

Na Windows sprawdź rozmowę podczas pracy, odczyt wczorajszego wpisu, nadpisanie notatki
i otwarcie starszej wersji, restart z zachowaniem tożsamości i otwartej pracy oraz rzeczywisty model
wykonujący wyszukanie → odczyt → odpowiedź bez ręcznego impulsu.
Próby publicznej poczty z TLS i odbiór instalatora pozostają otwarte.
