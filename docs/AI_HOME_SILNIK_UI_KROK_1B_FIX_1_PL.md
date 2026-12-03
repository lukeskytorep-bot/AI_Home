# AI Home — 1B FIX 1: poprawki po audycie

Data: 3 grudnia 2026. Baza publiczna: `7857e7626215c843e5943d442fe1b3b0e2a90f9a`
(`SILNIK_UI_KROK_1B`). Sprawdzono zgodność wszystkich plików poprzedniej nakładki 1B z tą bazą.

Zakres: trzy ustalenia audytu. Nie rozpoczyna to następnej paczki planu 1.2.
Wersja danych aplikacji pozostaje v22; dodano zgodny z nią indeks pomocniczy nazw wersji Biurka.
Nie zmieniono zależności, lockfile ani publicznych komend IPC.

## P1 — jedno źródło prawdy dla notatki

Zatwierdzona wersja w SQLite jest treścią zarządzanej notatki. Wersja i receipt zapisują się
w jednej transakcji. Plik powstaje dopiero po jej zatwierdzeniu i jest odtwarzaną kopią.
Błąd tej kopii nie wycofuje udanego zapisu wersji; Biurko i odczyt narzędziowy czytają wersję z bazy.

Przy starcie odtwarzane są kopie zatwierdzonych notatek. Lista Biurka również je uzgadnia,
a odczyt `note:<nazwa>` wybiera zatwierdzoną wersję zamiast niezgodnego pliku.
Wyświetlane metadane pochodzą z tego samego zapisu co odnośnik `note-version:<id>` i receipt.
Uzgadnianie kopii jest serializowane z nowymi zapisami; starszy wykonawca nie podmienia kopii
po zapisie nowszej wersji. Pliki robocze projekcji są w osobnym podkatalogu, poza listą i archiwum notatek.

Dotychczasowe pliki bez zapisanych wersji pozostają danymi zastanymi. Przed ich nadpisaniem
utrwalany jest pierwszy obraz poprzedniej treści, z oznaczeniem importu. Nie da się odtworzyć
niezapisanej dawnej treści, jeżeli wcześniejsza awaria 1B usunęła jej jedyny egzemplarz.
Awaria lub brak uprawnień systemu plików może opóźnić odbudowę kopii; zatwierdzona treść
pozostaje dostępna w bazie i w Biurku. Naprawa ta nie deklaruje odporności sprzętu na utratę zasilania.

**Dowody regresji:**

- Wyzwalacz SQLite odrzuca receipt nowego zapisu. Plik, bieżąca wersja i historia pozostają stare.
- Osobny proces odtwarza dawną granicę awarii: ma niezatwierdzoną wersję w transakcji,
  podmienia plik i kończy się przez `process::exit(87)`, bez destruktorów. Po otwarciu bazy
  niezatwierdzony zapis znika, a kopia pliku wraca do poprzedniej zatwierdzonej wersji.
- Sprawdzono również przeciwny przypadek: zatwierdzona nowa wersja i stara kopia pliku.
  Restart odbudowuje nową treść. Działają nazwy ze spacjami; plik roboczy nie staje się wynikiem wyszukania.

## P1 — wycofanie dostępu obejmuje wcześniejsze odczyty

Nowe potwierdzenia `memory_search` i `memory_read` zachowują fakt działania, wynik,
identyfikatory źródeł i hashe. Nie zachowują treści ani fragmentów jako ponownie używalnej pamięci.
Zapytanie odczytu utrwalane jest jako hash, gdy nie jest potrzebne do ustalenia wyniku.
Dotyczy to również `turnAcks`, kontynuacji i postępu tury.

Przy budowaniu następnego żądania modelu odnośniki są rozwiązywane od nowa, w zakresie profilu.
Bezpośredni odczyt pamięci sprawdza aktualny stan rekordu oraz dotychczasowe dowody zatwierdzenia wersji.
Wyłączony rekord zwraca brak dostępnego źródła, a wynik wcześniejszego wyszukiwania nie wnosi jego fragmentu.
Dotyczy to Czatu, inicjatywy oraz wspólnej pętli odczytu używanej przez Experimental.
Koszt rzeczywiście dołączonej treści nadal podlega budżetowi wejścia.

Stare kopie 1B są redukowane do odnośników przy starcie i w transakcji wyłączenia rekordu,
również przy powtórzeniu wyłączenia już wyłączonego rekordu. Przetwarzanie jest stronicowane.
Obejmuje potwierdzenia skrzynki, stan tur i kopie odczytów we wspólnym kontekście `chat_runs`.
Odczyt archiwum i automatyczny kontekst dodatkowo filtrują stare struktury na wejściu,
więc poprawność nie zależy wyłącznie od uprzedniego przejścia migracyjnego.
Karty odczytu otwierają źródło przez aktualną kontrolę dostępu.

To odcięcie automatycznych kopii wyników narzędzia. Nie usuwa zatwierdzonej wersji źródłowej
ani nie przepisuje wypowiedzi człowieka, końcowych odpowiedzi modelu i odrębnie napisanych notatek.
Historyczny podgląd zatwierdzania pamięci pozostaje materiałem audytowym; nie staje się alternatywną
ścieżką `memory_read` dla wyłączonego rekordu. Nie można cofnąć danych już wysłanych dostawcy przed wyłączeniem.

**Dowody regresji:** prawidłowo zatwierdzony rekord zostaje odczytany przez model, a nowe potwierdzenia
nie zawierają jego treści. Następnie do bazy trafiają kopie w formacie starego 1B — odczyt, fragment wyszukania,
kontynuacja i tura. Po wyłączeniu rekord nie występuje w wyszukiwaniu, kontekście, podglądzie potwierdzenia,
podglądzie tury ani w rzeczywistym kolejnym żądaniu HTTP do modelu. Jest też oddzielna próba czyszczenia
kopii po restarcie i test UI odmowy dostępu przy otwieraniu starej karty.

## P2 — znany wpis otwierany bez skanu archiwum

`memory_read` i `resident.archive.read` wybierają źródło bezpośrednio według jego rodzaju,
identyfikatora oraz profilu. Wersja notatki, pamięć, wiadomość, potwierdzenie i zadanie nie przechodzą
przez skan wyszukiwania. Bieżąca notatka wybierana po nazwie korzysta z częściowego indeksu
`desk_versions_by_name`, wskazującego zatwierdzone wersje Biurka.

Limit liczby trafień i limit danych wyszukiwania pozostają bez zmian. Mogą zatrzymać wyszukiwanie,
ale nie blokują otwarcia znanego wpisu. Zachowano ograniczenie wielkości przekazywanej treści
i aktualną kontrolę dostępu do rekordu pamięci. Przekazany identyfikator nie pozwala wyjść poza profil.

**Dowód regresji:** 64 wersje notatki o maksymalnym rozmiarze przekraczają próg 16 MiB.
Wyszukiwanie zwraca jawny błąd limitu, ale mała notatka i jej konkretna wersja otwierają się poprawnie.
Sprawdzono także odmowę dla innego profilu oraz rzeczywisty plan zapytania używający indeksu nazw.

## Wyniki i nałożenie

Dokładne polecenia, wyniki i logi: `docs/evidence/engine-ui-1b-fix-1/validation.json`
oraz pliki obok. Testy wykonano na Linux, bez domyślnych funkcji desktop.
Build Vite nadal zgłasza ostrzeżenie o rozmiarze głównego bundla.

1. Zachowaj swoje lokalne zmiany i sprawdź bazę `7857e76`, zawierającą poprzednie 1B.
2. Rozpakuj `AI_HOME_SILNIK_UI_KROK_1B_FIX_1_CHANGED_FILES.zip`. Skopiuj **zawartość** katalogu
   `AI_Home` do repozytorium i zastąp wymienione pliki. To poprawka na 1B, nie pełne źródła.
   Nie ma plików do usunięcia.
3. Przejrzyj zmiany w GitHub Desktop, zrób commit i uruchom CI.
4. Pozostaje odbiór Windows: czysta instalacja i aktualizacja istniejącego domu,
   zgodność Biurka po przerwaniu, wyłączenie odczytanego wspomnienia i otwarcie starszego linku.

Ta poprawka nie zalicza pełnego scalenia ścieżek Czatu i Domu, aktywnej syntezy Dreaming,
przejścia „Kontynuuj teraz” do innej sprawy ani prób z publiczną pocztą i rzeczywistym modelem na Windows.
