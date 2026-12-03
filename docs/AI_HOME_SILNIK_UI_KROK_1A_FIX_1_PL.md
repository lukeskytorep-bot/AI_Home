# AI Home — poprawka odbiorcza 1A / FIX 1

Data: 3 grudnia 2026. Zakres: trzy ustalenia audytu 1A, przed rozpoczęciem 1B.
Uwzględniono aktualny plan `AI_HOME_PLAN_ULEPSZENIA_SILNIK_I_UI_v1.2_PL.md`.
Ta poprawka nie wdraża nowych elementów pamięci i kontynuacji z kolejnych paczek planu.

## Baza i sposób dostawy

- Publiczna baza: `bb7796158d518967c8a3c2bf9ede769e2003706e`.
- Baza przeglądu zmian FIX 1: dokładna poprzednia nakładka 1A,
  `AI_HOME_SILNIK_UI_KROK_1A_CHANGED_FILES.zip`, SHA-256
  `f7ca1cb1146521d9ead21f0e257480295ba5f8edd8b25489ba4864762a890b41`.
- Główna paczka `AI_HOME_SILNIK_UI_KROK_1A_FIX_1_CHANGED_FILES.zip` jest **kumulatywna**:
  zawiera 1A wraz z poprawką. Zastępuje poprzedni ZIP 1A.
  Można ją nałożyć na dokładną publiczną bazę albo na bazę z nałożonym poprzednim 1A.
- Nie ma plików do usunięcia. Nie zmieniono zależności, lockfile, kontraktów IPC ani wersji bazy v22.

## Usunięte problemy

| Ustalenie | Zmiana | Dowód regresyjny |
|---|---|---|
| P1: zablokowany profil opóźnia inne profile | Wybór inicjatywy odrzuca profile z turą `running` lub `uncertain`. Termin ponowienia jest uwzględniany dla każdego kandydata przed wyborem minimum, także dla Doradcy i planisty Experimental. Wykonywany jest wybrany profil Experimental, bez ponownego wyboru ignorującego opóźnienie. | Test rzeczywistego planisty z A wymagającym uzgodnienia i B z wiadomością oraz lokalnym dostawcą modelu. B obsłużony w limicie 5 s; A pozostaje niepewny, z nieprzeczytanym wejściem. Osobny test porównuje dwóch kandydatów z różnymi terminami ponowienia. |
| P1: koniec tury zapisywany w kilku etapach | Jedna transakcja `BEGIN IMMEDIATE` zapisuje potwierdzenie przechwyconych wejść, ewentualną kontynuację, stan inicjatywy i przebudzenia, receipt oraz zakończenie zajętej tury. Błąd dowolnego zapisu wycofuje całą tę zmianę. Zewnętrzne działania i ich wcześniej utrwalone wyniki pozostają poza tą transakcją. | Osiem wariantów: odpoczynek lub kontynuacja, po trzy wymuszone błędy zapisu i jeden sukces. Po zamknięciu i ponownym otwarciu prawdziwej bazy: wszystkie końcowe zmiany albo żadna. Przy błędzie tura jest `uncertain`, wejście nadal `unread`, a automatyczne ponowienie jest blokowane. |
| P2: oś pomija zakończenie zadania i przyczynę wyniku poczty | Oś czyta `async_task_result` z identyfikatorem zadania. Zakończenie zastępuje kartę zlecenia według `taskId`, niezależnie od kolejności zdarzeń. Pokazuje faktyczne źródła, fragment odczytu lub błąd. Wewnętrzna kontynuacja bez `taskId` nie tworzy fikcyjnej karty zakończonego zadania. Poczta odróżnia przyjęcie przez serwer, brak wysyłki i brak potwierdzenia, z przyczyną transportu. | Test odświeżenia działającego widoku: zlecenie → sukces i błąd, zachowany szkic wiadomości, jeden wpis zadania, bez aktywnego linku `javascript:`. Drugi test sprawdza trzy stany SMTP i przyczynę zarówno na kartach narzędzi, jak i wiadomościach. |

Po błędzie domknięcia nie odtwarzamy w ciemno operacji zewnętrznej.
Tura i wcześniej zapisane ACK pozostają materiałem do uzgodnienia.
Udany zapis końca tury pozostawia ją `completed` także po restarcie,
a receipt umożliwia zwrot tego samego wyniku bez ponownego wykonania.

Testy awarii zapisu używają wyzwalaczy SQLite `RAISE(ABORT)` przy aktualizacji inicjatywy,
zapisie receipt i zamykaniu tury. Sprawdzają restart po wycofaniu i po zatwierdzeniu.
Nie są symulacją fizycznej utraty zasilania ani odbiorem instalatora Windows.

## Walidacja

Dokładne polecenia, wyniki i środowisko: `docs/evidence/engine-ui-1a-fix-1/validation.json`.
Pełne logi znajdują się w tym samym katalogu. Build Vite nadal zgłasza ostrzeżenie
o wielkości głównego bundla; kompilacja kończy się powodzeniem.
Testy poczty korzystają z kontrolowanych serwerów lokalnych, a test planisty
z lokalnego dostawcy zgodnego z OpenAI. Nie są próbą publicznej poczty z TLS.

## Nałożenie przez GitHub Desktop

1. Zachowaj swoje lokalne zmiany i sprawdź bazę. Przy zmianach wykonanych po 1A przejrzyj konflikty.
2. Rozpakuj nowy ZIP CHANGED_FILES. **Zawartość** katalogu `AI_Home` skopiuj do katalogu repozytorium,
   w którym są `package.json` i `src-tauri`, zastępując wymienione pliki.
   Nie twórz dodatkowego `AI_Home/AI_Home`. Nie trzeba wcześniej nakładać starego ZIP-a 1A.
3. Przejrzyj zmiany w GitHub Desktop, zrób commit i uruchom CI.
4. Po zielonym CI wykonaj odbiór Windows opisany poniżej i we wcześniejszym raporcie 1A.

Pakiet do audytu zawiera nakładkę kumulatywną, mniejszą nakładkę tylko FIX 1 na poprzednie 1A,
hashe przed i po zmianie oraz logi. Mniejsza nakładka służy porównaniu i odtworzeniu;
do zwykłego nałożenia wystarcza główny ZIP kumulatywny.

## Odbiór nadal otwarty

- Windows z rzeczywistym modelem i kontrolowaną pocztą: wysyłka, odbiór, złe hasło,
  niepewna wysyłka, restart i brak duplikatu.
- Próba dwóch mieszkańców: A wymaga uzgodnienia, B otrzymuje odpowiedź bez czekania na A.
- Oś: po wyszukiwaniu karta przestaje pokazywać kolejkę i przedstawia źródła albo przyczynę błędu.
- Pełne połączenie starego Czatu z Domem, wspólny kontekst i pamięć to nadal 1B.
- Integracja odbiornika z cyklem życia zarządzanego Community host pozostaje osobnym zadaniem.

Poprawka usuwa trzy wskazane braki kodu 1A. Nie zamyka całej paczki 1 ani odbioru Windows.
