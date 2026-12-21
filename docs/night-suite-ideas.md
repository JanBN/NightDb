# Night Suite — Návrh ďalších aplikácií

Rozšírenie rodiny natívnych vývojárskych nástrojov v štýle **NightDB** a **NightGit**:
- **Rust + `egui` / `eframe`** — jeden prenosný `.exe` súbor, okamžitý štart, minimálna spotreba RAM, žiadny Electron.
- **Jednotné UX** — VS Code témy (Open VSX), svetlý/tmavý režim, príkazová paleta (`Ctrl+K`), rýchle vyhľadávanie (`Ctrl+P`), taby a ukladanie workspace.
- **Bezpečnosť na Windows** — šifrovanie citlivých údajov cez Windows DPAPI.

---

## 1. NightAPI — Totálna náhrada za Postman

### Prečo ju spraviť
Postman je dnes ťažký Electron klient s núteným prihlasovaním do cloudu, platenými limitmi na lokálne kolekcie a vysokou spotrebou RAM. **NightAPI** má byť blesková, 100 % lokálna a Git-friendly náhrada.

### Kľúčové funkcie
- **Všetky moderné protokoly v jednom okne**
  - **HTTP / REST** (všetky metódy, query params, headers, cookies, multipart form-data, binary upload/download).
  - **GraphQL** (načítanie schémy cez introspection, autocomplete, variables editor).
  - **gRPC** (načítanie `.proto` súborov alebo server reflection, unary aj streaming volania).
  - **WebSockets & SSE (Server-Sent Events)** — live prúd správ s filtrovaním a odosielaním.
- **Git-friendly kolekcie (bez cloud lock-in)**
  - Každý request a kolekcia sú uložené ako čitateľné textové súbory (YAML/JSON/TOML) priamo v priečinku projektu, takže ich môžeš verzovať v Gite (a vidieť diffy v **NightGit**).
- **Prostredia a premenné**
  - Premenné typu `{{baseUrl}}`, `{{apiKey}}`, `{{token}}` na úrovni Global / Collection / Environment.
  - Tajné premenné (tokeny, heslá) uložené mimo Git, šifrované cez **DPAPI**.
- **Autentifikácia**
  - Bearer Token, Basic Auth, API Key, OAuth 2.0 (s automatickým refreshom tokenu), NTLM, klientské certifikáty.
- **Skriptovanie a testy**
  - Extrakcia hodnôt z odpovede (napr. vytiahnutie `access_token` z `/login` priamo do premennej bez písania kódu cez JSONPath, alebo ľahký skriptovací engine).
  - Asercie (status code, čas odpovede, prítomnosť poľa v JSON) a **Collection Runner** na hromadné spustenie celej kolekcie.
- **Vývojárske vychytávky**
  - **Import / Export**: Postman v2.1 kolekcie + environments, OpenAPI 3 / Swagger, cURL, HAR.
  - **Response Diff**: porovnanie dvoch odpovedí vedľa seba (napr. Dev vs. Prod).
  - **Code Generator**: jedným klikom skopíruješ request ako `curl`, Rust (`reqwest`), C# (`HttpClient`), JS (`fetch`) alebo Python (`requests`).
  - **História všetkých volaní** (lokálna SQLite databáza) + voliteľný **MCP server** pre AI agentov (s rovnakým schvaľovacím UI ako v NightDB).

### Technický základ (Rust)
- `reqwest` (HTTP), `tokio-tungstenite` (WebSockets), `tonic` (gRPC), `egui` + virtualizovaný JSON/XML tree viewer pre veľké odpovede.

---

## 2. NightSSH — SSH, SFTP a Docker v jednom kokpite

### Prečo spojiť SSH a Docker
Vývojár sa bežne pripája na lokálny Docker na svojom PC a zároveň cez SSH na testovacie/produkčné Linux servery, kde takisto bežia Docker kontajnery. Spojením do jednej aplikácie získaš **jeden natívny nástroj pre lokálny aj vzdialený infraštruktúrny svet** — bez potreby držať otvorený Docker Desktop, PuTTY/Termius a WinSCP naraz.

### Kľúčové funkcie
- **Správca serverov a pripojení**
  - Skupiny, tagy, farebné odznaky prostredí (`DEV`, `STAGE`, `PROD` s varovaním pred deštruktívnymi akciami).
  - Podpora SSH kľúčov (Ed25519, RSA), hesiel, SSH agenta aj **Jump Host / Bastion** serverov. Citlivé údaje v DPAPI.
- **Natívny multi-tab SSH terminál**
  - Viacero tabov a split-pane (rozdelenie obrazovky vedľa seba), vyhľadávanie v histórii terminálu, klávesové skratky.
  - **Snippety príkazov**: uložené často používané príkazy a skripty spustiteľné jedným klikom alebo cez `Ctrl+K`.
  - **Server Health Bar**: nenápadná lišta s aktuálnym vyťažením CPU, RAM a disku pripojeného servera.
- **Integrovaný SFTP File Manager**
  - Dual-pane (lokálny disk vs. vzdialený server), drag & drop prenos súborov, zobrazenie oprávnení (`chmod`), rýchly editor konfiguračných súborov (`.conf`, `.yml`, `.env`).
- **SSH Tunely (Port Forwarding)**
  - Vizuálny zoznam tunelov (`Local -L`, `Remote -R`, `Dynamic SOCKS -D`) so zapínaním/vypínaním na jeden prepínač a indikátorom stavu.
- **Docker & Docker Compose manažér (lokálny aj vzdialený cez SSH)**
  - Funguje proti lokálnemu Docker/Podman démonovi **aj proti Dockeru na vzdialenom serveri priamo cez SSH pripojenie** (bez otvárania Docker portu do siete).
  - Prehľad **Containers, Compose Stacks, Images, Volumes, Networks**.
  - **Live logy** kontajnerov (s filtrovaním, hľadaním a farebným zvýrazňovaním), **Exec shell** priamo do nového tabu terminálu.
  - Real-time grafy CPU / RAM / Network I/O, inšpekcia environment premenných a mountovaných zložiek.
  - Akcie na klik: Start, Stop, Restart, Pause, Remove, `docker compose up/down/pull`, Prune nepoužívaných images.

### Technický základ (Rust)
- `russh` (čistý async Rust SSH/SFTP klient), `bollard` (Docker API klient podporujúci lokálny pipe/socket aj tunel cez SSH), `alacritty_terminal` alebo `vt100` (terminálová emulácia).

---

## 3. NightPorts — Vývojársky Process & Port Manager

### Prečo ju spraviť
Každý vývojár pozná chybu `Address already in use (port 3000 / 5000 / 8080)` a následné hľadanie cez `netstat -ano | findstr :3000` a `taskkill /PID ... /F`. **NightPorts** vyrieši tento problém za sekundu.

### Kľúčové funkcie
- **Okamžitý prehľad otvorených portov (TCP / UDP)**
  - Stĺpce: Port, Protokol, Stav (`LISTEN`, `ESTABLISHED`), Názov procesu, PID, Cesta k `.exe`, Kompletný príkazový riadok (`Command Line`) a pracovný priečinok (`CWD`) — aby si hneď vedel, *ktorý* z 5 bežiacich `node.exe` alebo `dotnet.exe` patrí ktorému projektu.
- **Smart filtrovanie**
  - Prepínač **"Dev only"** (skryje systémový šum Windows ako `svchost.exe`, `System`, RPC porty).
  - Okamžité vyhľadávanie podľa portu (`5432`), názvu procesu (`postgres`) alebo názvu projektu.
- **Akcie na jeden klik**
  - **Kill** a **Kill Process Tree** (ukončí proces aj jeho podprocesy, s ochranou proti omylnému zabitiu systémových procesov).
  - **Otvoriť v prehliadači** (`http://localhost:<port>`), skopírovať URL alebo PID, otvoriť priečinok projektu v Exploreri / termináli.
- **Detail procesu**
  - Strom rodičovských a detských procesov, aktuálne CPU/RAM, všetky porty otvorené daným procesom.
- **Bonus — Dev Services Panel & Tray ikona**
  - Možnosť definovať si obľúbené lokálne dev služby (napr. frontend, API, worker) a spúšťať/reštartovať ich jedným klikom priamo zo systémovej lišty.

### Technický základ (Rust)
- Windows IP Helper API cez `windows` crate (`GetExtendedTcpTable`, `GetExtendedUdpTable`) + `sysinfo` na detaily procesov, CPU/RAM a strom procesov.

---

## 4. NightEnv — Správca `.env` súborov, tajomstiev a prostredí

Keďže si chcel podrobne vysvetliť, čo sú `.env` súbory, čo je **DPAPI** a ako celé **NightEnv** funguje, tu je kompletný rozpis.

### Čo sú `.env` súbory a premenné prostredia (Environment Variables)?
Keď píšeš aplikáciu (backend, web, API, skript), potrebuje konfiguračné údaje, ktoré sa **menia podľa prostredia** (tvoj PC vs. test server vs. produkcia) alebo sú **tajné**:
- pripojenie do databázy (`DATABASE_URL=postgres://user:tajneheslo@localhost:5432/app`),
- API kľúče (`OPENAI_API_KEY=sk-...`, `STRIPE_SECRET_KEY=...`),
- porty a feature flagy (`PORT=8080`, `ENABLE_DEBUG=true`).

Tieto údaje **nepatria priamo do zdrojového kódu ani do Gitu** (lebo by si heslá a kľúče nahral do repozitára). Preto sa dávajú do lokálneho textového súboru `.env` (ktorý je v `.gitignore`), a aplikácia si ich pri štarte načíta ako tzv. **premenné prostredia (environment variables)**.

**Aké problémy s `.env` vznikajú v praxi?**
1. **Chaos vo verziách**: Máš `.env`, `.env.local`, `.env.dev`, `.env.staging`, `.env.prod` rozhádzané po desiatkach projektov.
2. **Chýbajúce kľúče**: Kolega (alebo ty pred mesiacom) pridal nový kľúč `REDIS_URL`, aplikácia spadne a ty netušíš, čo chýba v tvojom lokálnom `.env`.
3. **Heslá v čistom texte na disku**: Obyčajný `.env` súbor je obyčajný nezašifrovaný text — akýkoľvek skript, malware alebo náhodný zálohovací nástroj si vie prečítať tvoje produkčné kľúče.
4. **Nezálohované konfigurácie**: Keď zmažeš priečinok projektu alebo prejdeš na nový PC, všetky `.env` súbory (keďže neboli v Gite) zmiznú.

---

### Čo je DPAPI (Windows Data Protection API)?
**DPAPI** je šifrovací mechanizmus zabudovaný priamo v operačnom systéme Windows (funkcie `CryptProtectData` a `CryptUnprotectData`). Mimochodom, **už ho používaš aj v NightDB** na šifrovanie hesiel k databázam!

**Ako funguje v praxi:**
- Keď aplikácia (napr. NightEnv alebo NightDB) chce uložiť tajné heslo na disk, neuloží ho ako čistý text, ale zavolá Windows API `CryptProtectData`.
- Windows tieto dáta **zašifruje kľúčom, ktorý je naviazaný priamo na tvoj Windows používateľský účet a tvoj počítač**.
- Na disk sa zapíše len zašifrovaná binárna zmäť bajtov.
- Keď aplikáciu nabudúce spustíš pod svojím Windows účtom, zavolá `CryptUnprotectData` a Windows dáta automaticky rozšifruje — **bez toho, aby si musel zakaždým zadávať nejaké master heslo**.
- Ak by niekto ten istý zašifrovaný súbor skopíroval na iný počítač alebo pod iný Windows účet, **nedokáže ho prečítať**.

> **Dôležité vedieť o DPAPI:** Práve preto, že je viazané na konkrétny Windows účet a inštaláciu, ak preinštaluješ Windows bez zálohy, DPAPI súbor sa nedá otvoriť. Preto má NightEnv (podobne ako NightDB pri exporte pripojení) funkciu **Export / Import zašifrovaného balíka chráneného heslom** (napr. Argon2 + AES-256-GCM) na bezpečný prenos na nový počítač alebo zálohu.

---

### Čo presne robí NightEnv a ako funguje?
**NightEnv** je centrálny lokálny trezor a editor všetkých tvojich `.env` konfigurácií a tajomstiev na jednom mieste.

#### 1. Centrálny šifrovaný trezor (Vault)
- Všetky projekty a ich prostredia (`Local`, `Dev`, `Staging`, `Prod`) máš prehľadne v ľavom strome (podobne ako repozitáre v NightGit alebo pripojenia v NightDB).
- Samotné hodnoty sú na disku uložené v zašifrovanej forme cez **DPAPI**.
- V UI sú tajné hodnoty predvolene zamaskované (`••••••••`) s očkom na zobrazenie — bezpečné pri zdieľaní obrazovky (screen-sharing).

#### 2. Vizuálny Diff medzi prostrediami (Env Diff)
- Otvoríš si vedľa seba `Local` vs. `Staging` vs. `Prod` (alebo `.env` vs. `.env.example`).
- NightEnv okamžite zvýrazní:
  - **chýbajúce kľúče** (napr. v `Prod` chýba kľúč, ktorý si pridal v `Local`),
  - **rozdielne hodnoty**,
  - **nepoužívané / extra kľúče**.
- Jedným klikom skopíruješ chýbajúci kľúč z jedného prostredia do druhého.

#### 3. Tri spôsoby, ako NightEnv dodá premenné tvojej aplikácii
1. **Sync do `.env` súboru**: Klikneš *"Apply to project"* a NightEnv zapíše vybraný profil (napr. `Dev`) do `C:\projekty\moja-appka\.env`. Ak chceš prepnúť lokálny vývoj na `Staging`, prepneš profil jedným klikom.
2. **Generovanie `.env.example`**: Jedným klikom vygeneruje čistý `.env.example` do Gitu (obsahuje len názvy kľúčov a komentáre, žiadne heslá).
3. **Spustenie bez `.env` na disku (CLI Env Injection)** *(najbezpečnejší režim)*:
   - NightEnv môže mať malý CLI režim:
     ```powershell
     nightenv run --project moja-appka --env dev -- cargo run
     ```
   - NightEnv rozšifruje tajomstvá v pamäti, vloží ich priamo ako environment variables do spúšťaného procesu (`cargo run`, `npm run dev`, `dotnet run`) a **na disku vôbec neexistuje žiadny nezašifrovaný `.env` súbor**.

#### 4. Bezpečnostné a vývojárske kontroly
- **Gitignore guard**: Upozorní ťa, ak projekt nemá `.env` zapísaný v `.gitignore`.
- **Validátor hodnôt**: Kontroluje prázdne hodnoty, zlé URL, neplatné čísla portov alebo rozbitý JSON v premenných.
- **Lokálne HTTPS certifikáty (bonus)**: Jedným klikom vygeneruje dôveryhodný lokálny TLS certifikát pre `localhost` / `*.local` (náhrada za ručné klikanie s `mkcert` / OpenSSL).
- **Budúce prepojenie so sériou Night**: Ostatné aplikácie (NightAPI, NightDB, NightSSH) si môžu vedieť natiahnuť tajomstvá z rovnakého trezoru bez duplikovania hesiel.

---

## Odporúčané poradie realizácie

Ak chceš ísť od najrýchlejších víťazstiev po najväčšie vlajkové lode:

1. **NightPorts** *(1 noc)* — najmenší rozsah, okamžitý každodenný úžitok, skvelé na vyskúšanie zdieľaného UI základu.
2. **NightEnv** *(1–2 noci)* — stredný rozsah, hneď využiješ skúsenosti s DPAPI z NightDB a urobíš si poriadok vo všetkých projektoch.
3. **NightAPI** *(2–3 noci)* — veľká vlajková loď popri NightDB a NightGit, najväčšia úspora RAM namiesto Postmanu.
4. **NightSSH (+ Docker)** *(3+ noci)* — najkomplexnejší projekt (terminálová emulácia + SFTP + Docker API), ale obrovská pridaná hodnota pre servery a kontajnery.

### Tip na zdieľaný základ (`night-kit`)
Pred začatím tretej aplikácie sa oplatí vytiahnuť spoločné moduly z **NightDB** a **NightGit** do jedného lokálneho Rust crate-u (napr. `night-kit`):
- Open VSX loader a VS Code témy,
- `Ctrl+K` command palette, tab bar, UI zoom a compact density,
- Windows DPAPI wrapper + heslom chránený export/import,
- virtualizovaná tabuľka a MCP approval komponent.
