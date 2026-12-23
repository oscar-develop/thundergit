//! The help: what each part of ThunderGit does, by topics that open one by one, with a search.
//! It is a section of the settings page.
//!
//! The text of a topic is written in lines: `- ` starts a list item and `` `code` `` is drawn
//! as code.

use eframe::egui::text::LayoutJob;
use eframe::egui::{
    CursorIcon, Label, Rect, RichText, Role, Sense, TextFormat, Ui, WidgetInfo, vec2,
};
use thundergit_core::Text;
use thundergit_core::search::fold;

use crate::i18n::{self, tr};
use crate::theme::{self, palette};
use crate::widgets::controls;
use crate::widgets::icons;

struct Topic {
    title: Text,
    body: Text,
}

const fn topic(title: Text, body: Text) -> Topic {
    Topic { title, body }
}

const TOPICS: &[Topic] = &[
    topic(
        Text::new("Para empezar", "Per començar", "Getting started"),
        Text::new(
            "ThunderGit trabaja con el git que tienes instalado: todo lo que haces aquí lo ves también en la terminal, y al revés.\n\
             - `Clonar` descarga un repositorio de una URL; `Añadir existente` abre uno que ya tienes; `Buscar en carpeta` busca los que haya dentro de una carpeta. También puedes arrastrar la carpeta a la ventana.\n\
             - Cada repositorio se abre en una pestaña, y al volver a abrir ThunderGit siguen ahí.\n\
             - A la izquierda están las vistas (estado, historia, búsqueda, estadísticas), las ramas, etiquetas, remotos, stashes y submódulos.",
            "ThunderGit treballa amb el git que tens instal·lat: tot el que fas aquí ho veus també a la terminal, i al revés.\n\
             - `Clona` descarrega un repositori d'una URL; `Afegeix-ne un d'existent` n'obre un que ja tens; `Cerca en una carpeta` cerca els que hi hagi dins d'una carpeta. També pots arrossegar la carpeta a la finestra.\n\
             - Cada repositori s'obre en una pestanya, i en tornar a obrir ThunderGit encara hi són.\n\
             - A l'esquerra hi ha les vistes (estat, història, cerca), les branques, etiquetes, remots, stashes i submòduls.",
            "ThunderGit works with the git you have installed: whatever you do here you also see in the terminal, and the other way round.\n\
             - `Clone` downloads a repository from a URL; `Add existing` opens one you already have; `Scan folder` looks for the ones inside a folder. You can also drop the folder on the window.\n\
             - Each repository opens in a tab, and they are still there when you open ThunderGit again.\n\
             - On the left are the views (status, history, search, statistics), the branches, tags, remotes, stashes and submodules.",
        ),
    ),
    topic(
        Text::new(
            "La lista de repositorios",
            "La llista de repositoris",
            "The list of repositories",
        ),
        Text::new(
            "Muestra la rama de cada uno, si tiene cambios y cuántos commits le faltan por subir o bajar.\n\
             - Agrúpalos en carpetas y pliégalas una a una o todas a la vez.\n\
             - Arrastra un repositorio a otra carpeta, o una carpeta más arriba o más abajo, para ponerlos en el orden que quieras. El clic derecho hace lo mismo sin arrastrar.\n\
             - Elige varios con su casilla, Ctrl+Clic o Mayús+Clic para abrirlos, moverlos o quitarlos de la lista. Quitarlos no borra nada del disco.\n\
             - La pestaña Remotos lista los de tus cuentas de GitHub y GitLab para clonarlos.",
            "Mostra la branca de cadascun, si té canvis i quants commits li falten per pujar o baixar.\n\
             - Agrupa'ls en carpetes i plega-les una a una o totes alhora.\n\
             - Arrossega un repositori a una altra carpeta, o una carpeta més amunt o més avall, per posar-los en l'ordre que vulguis. El clic dret fa el mateix sense arrossegar.\n\
             - Tria'n diversos amb la casella, Ctrl+Clic o Maj+Clic per obrir-los, moure'ls o treure'ls de la llista. Treure'ls no esborra res del disc.\n\
             - La pestanya Remots llista els dels teus comptes de GitHub i GitLab per clonar-los.",
            "Shows each one's branch, whether it has changes and how many commits it is ahead or behind.\n\
             - Group them in folders and fold them one by one or all at once.\n\
             - Drag a repository to another folder, or a folder further up or down, to put them in the order you like. A right click does the same without dragging.\n\
             - Choose several with their box, Ctrl+Click or Shift+Click to open them, move them or take them off the list. That deletes nothing from the disk.\n\
             - The Remote tab lists the ones of your GitHub and GitLab accounts to clone them.",
        ),
    ),
    topic(
        Text::new(
            "Estado: preparar y hacer commit",
            "Estat: preparar i fer commit",
            "Status: staging and committing",
        ),
        Text::new(
            "Un commit guarda solo lo que has preparado (staged). Los archivos cambiados están en una lista y los preparados en otra.\n\
             - Marca un archivo, o pulsa Espacio, para prepararlo. En el diff puedes preparar un bloque o líneas sueltas (clic, y Mayús+clic para un rango).\n\
             - El diff abierto se actualiza solo cuando guardas el archivo en tu editor.\n\
             - Descartar borra tus cambios y no se puede deshacer: por eso pide confirmación.\n\
             - Escribe el mensaje y pulsa Ctrl+Enter. `Corregir el último commit` (amend) lo rehace en vez de crear otro.\n\
             - El clic derecho en un archivo permite ignorarlo, dejar de seguirlo o abrirlo.",
            "Un commit desa només el que has preparat (staged). Els fitxers canviats són en una llista i els preparats en una altra.\n\
             - Marca un fitxer, o prem Espai, per preparar-lo. Al diff pots preparar un bloc o línies soltes (clic, i Maj+clic per a un interval).\n\
             - El diff obert s'actualitza sol quan deses el fitxer al teu editor.\n\
             - Descartar esborra els teus canvis i no es pot desfer: per això demana confirmació.\n\
             - Escriu el missatge i prem Ctrl+Enter. `Esmena l'últim commit` (amend) el refà en comptes de crear-ne un altre.\n\
             - El clic dret en un fitxer permet ignorar-lo, deixar de seguir-lo o obrir-lo.",
            "A commit keeps only what you have staged. Changed files are in one list and staged ones in another.\n\
             - Tick a file, or press Space, to stage it. In the diff you can stage a hunk or single lines (click, and Shift+click for a range).\n\
             - The open diff updates by itself when you save the file in your editor.\n\
             - Discarding deletes your changes and can't be undone: that is why it asks first.\n\
             - Write the message and press Ctrl+Enter. `Amend last commit` remakes it instead of creating another.\n\
             - A right click on a file lets you ignore it, stop tracking it or open it.",
        ),
    ),
    topic(
        Text::new("Historia y grafo", "Història i graf", "History and graph"),
        Text::new(
            "Cada punto es un commit; las líneas de colores son las ramas y dónde se separan o se juntan.\n\
             - Arriba eliges todas las ramas o solo la actual, el orden y si se ven las remotas; el filtro busca por mensaje, autor o hash sin distinguir mayúsculas ni tildes.\n\
             - Al elegir un commit ves sus archivos y sus cambios.\n\
             - El clic derecho en un commit tiene crear rama o etiqueta, cherry-pick, revert, reset, comparar, guardar como parche y exportar en zip.\n\
             - La vista Búsqueda mira toda la historia, también dentro del contenido de los archivos.\n\
             - Con un commit encontrado, clic derecho › `Ver en el árbol completo` lo enseña en su sitio, entre los demás.",
            "Cada punt és un commit; les línies de colors són les branques i on se separen o s'ajunten.\n\
             - A dalt tries totes les branques o només l'actual, l'ordre i si es veuen les remotes; el filtre cerca per missatge, autor o hash sense distingir majúscules ni accents.\n\
             - En triar un commit en veus els fitxers i els canvis.\n\
             - El clic dret en un commit té crear branca o etiqueta, cherry-pick, revert, reset, comparar, desar com a pedaç i exportar en zip.\n\
             - La vista Cerca mira tota la història, també dins del contingut dels fitxers.\n\
             - Amb un commit trobat, clic dret › `Mostra a l'arbre complet` l'ensenya al seu lloc, entre els altres.",
            "Each dot is a commit; the coloured lines are the branches and where they part or join.\n\
             - At the top you choose every branch or only the current one, the order and whether remote ones are shown; the filter looks for a message, author or hash, ignoring capitals and accents.\n\
             - Choosing a commit shows its files and changes.\n\
             - A right click on a commit has create branch or tag, cherry-pick, revert, reset, compare, save as a patch and export as a zip.\n\
             - The Search view looks through the whole history, inside the content of the files too.\n\
             - With a commit found, right click › `Show in the full tree` shows it in its place, among the others.",
        ),
    ),
    topic(
        Text::new("Estadísticas", "Estadístiques", "Statistics"),
        Text::new(
            "Quién ha hecho commits y cuándo, en todas las ramas o solo en la actual.\n\
             - Las barras son los commits de cada día del mes, o de cada mes del año; con las flechas cambias de periodo.\n\
             - También los verás por día de la semana y por hora, según el reloj de quien hizo el commit.\n\
             - La tabla tiene los commits de cada persona, el primero y el último. Con el selector de arriba, o con un clic en alguien, todas las gráficas pasan a ser solo de esa persona.\n\
             - Una persona es un correo, aunque cambie de nombre. También se juntan los correos distintos con el mismo nombre y los que solo tienen una errata en el dominio.",
            "Qui ha fet commits i quan, en totes les branques o només en l'actual.\n\
             - Les barres són els commits de cada dia del mes, o de cada mes de l'any; amb les fletxes canvies de període.\n\
             - També els veuràs per dia de la setmana i per hora, segons el rellotge de qui va fer el commit.\n\
             - La taula té els commits de cada persona, el primer i l'últim. Amb el selector de dalt, o amb un clic en algú, totes les gràfiques passen a ser només d'aquella persona.\n\
             - Una persona és un correu, encara que canviï de nom. També s'ajunten els correus diferents amb el mateix nom i els que només tenen una errada al domini.",
            "Who committed and when, in every branch or only in the current one.\n\
             - The bars are the commits of each day of the month, or of each month of the year; the arrows change the period.\n\
             - They are also shown by day of the week and by hour, by the clock of whoever committed.\n\
             - The table has each person's commits, the first and the last. With the selector at the top, or a click on someone, every chart becomes only theirs.\n\
             - A person is an email, even if their name changes. Different emails with the same name are joined too, and those with just a slip in the domain.",
        ),
    ),
    topic(
        Text::new(
            "Fetch, pull y push",
            "Fetch, pull i push",
            "Fetch, pull and push",
        ),
        Text::new(
            "- Fetch pregunta al servidor qué hay de nuevo, sin tocar tus archivos.\n\
             - Pull trae lo nuevo y lo une a tu rama, con merge o con rebase.\n\
             - Push sube tus commits. Puedes subir varias ramas a la vez.\n\
             - Forzar un push reescribe la rama del servidor. ThunderGit usa siempre `--force-with-lease`, que se niega si alguien ha subido algo que no has visto, y pide confirmar dos veces.\n\
             - El fetch automático se activa en los ajustes.",
            "- Fetch pregunta al servidor què hi ha de nou, sense tocar els teus fitxers.\n\
             - Pull porta les novetats i les uneix a la teva branca, amb merge o amb rebase.\n\
             - Push puja els teus commits. Pots pujar diverses branques alhora.\n\
             - Forçar un push reescriu la branca del servidor. ThunderGit fa servir sempre `--force-with-lease`, que s'hi nega si algú ha pujat alguna cosa que no has vist, i demana confirmar dues vegades.\n\
             - El fetch automàtic s'activa a la configuració.",
            "- Fetch asks the server what is new, without touching your files.\n\
             - Pull brings what is new and joins it to your branch, with a merge or a rebase.\n\
             - Push uploads your commits. You can push several branches at once.\n\
             - Forcing a push rewrites the server's branch. ThunderGit always uses `--force-with-lease`, which refuses if someone has pushed something you haven't seen, and asks you to confirm twice.\n\
             - Automatic fetch is turned on in the settings.",
        ),
    ),
    topic(
        Text::new(
            "Ramas, merge y rebase",
            "Branques, merge i rebase",
            "Branches, merge and rebase",
        ),
        Text::new(
            "Doble clic en una rama cambia a ella; su clic derecho tiene renombrar, borrar, subir y lo demás.\n\
             - Merge une otra rama a la actual y conserva las dos historias. Puede ser fast-forward, con commit propio o squash (todo en un solo commit).\n\
             - Rebase vuelve a poner tus commits encima de otra rama y deja una historia recta. No lo hagas con commits que ya usan otras personas.\n\
             - El rebase interactivo permite reordenar arrastrando, juntar, editar, renombrar o quitar commits.\n\
             - Si algo queda a medias, sale un aviso con Continuar, Saltar y Abortar; abortar lo deja como estaba.",
            "Doble clic en una branca hi canvia; el seu clic dret té canviar el nom, esborrar, pujar i la resta.\n\
             - Merge uneix una altra branca a l'actual i conserva les dues històries. Pot ser fast-forward, amb commit propi o squash (tot en un sol commit).\n\
             - Rebase torna a posar els teus commits damunt d'una altra branca i deixa una història recta. No ho facis amb commits que ja fan servir altres persones.\n\
             - El rebase interactiu permet reordenar arrossegant, ajuntar, editar, canviar el nom o treure commits.\n\
             - Si alguna cosa queda a mitges, surt un avís amb Continua, Salta i Avorta; avortar ho deixa com estava.",
            "A double click on a branch switches to it; its right click has rename, delete, push and the rest.\n\
             - Merge joins another branch to the current one and keeps both histories. It can be fast-forward, with its own commit or squash (everything in one commit).\n\
             - Rebase puts your commits again on top of another branch and leaves a straight history. Don't do it with commits other people already use.\n\
             - The interactive rebase lets you reorder by dragging, join, edit, reword or drop commits.\n\
             - When something is left halfway a banner offers Continue, Skip and Abort; aborting leaves it as it was.",
        ),
    ),
    topic(
        Text::new(
            "Resolver conflictos",
            "Resoldre conflictes",
            "Resolving conflicts",
        ),
        Text::new(
            "Hay conflicto cuando dos ramas cambian las mismas líneas. Los archivos afectados salen en la vista de estado.\n\
             - En cada región ves la versión nuestra y la de la otra rama; elige una, las dos en el orden que quieras o la base.\n\
             - También puedes editar el resultado a mano.\n\
             - Guarda y marca como resuelto; cuando no quede ninguno, pulsa Continuar.\n\
             - Si prefieres, resuelve el archivo entero con una versión o abre tu herramienta de merge.",
            "Hi ha conflicte quan dues branques canvien les mateixes línies. Els fitxers afectats surten a la vista d'estat.\n\
             - A cada regió veus la versió nostra i la de l'altra branca; tria'n una, totes dues en l'ordre que vulguis o la base.\n\
             - També pots editar el resultat a mà.\n\
             - Desa i marca com a resolt; quan no en quedi cap, prem Continua.\n\
             - Si ho prefereixes, resol el fitxer sencer amb una versió o obre la teva eina de merge.",
            "There is a conflict when two branches change the same lines. The files affected are in the status view.\n\
             - In each region you see our version and the other branch's; take one, both in the order you want or the base.\n\
             - You can also edit the result by hand.\n\
             - Save and mark as resolved; when there are none left, press Continue.\n\
             - If you prefer, resolve the whole file with one version or open your merge tool.",
        ),
    ),
    topic(
        Text::new("Deshacer cosas", "Desfer coses", "Undoing things"),
        Text::new(
            "- Quitar un archivo de preparados: desmárcalo; sus cambios siguen ahí.\n\
             - Corregir el último commit, si no lo has subido: marca `Corregir el último commit`.\n\
             - Deshacer un commit ya subido: Revertir crea otro que hace lo contrario.\n\
             - Volver a un punto anterior: Reset. Soft conserva los cambios preparados, mixed los deja sin preparar y hard los borra.\n\
             - Apartar lo que tienes a medias: Stash lo guarda y lo recuperas después.",
            "- Treure un fitxer dels preparats: desmarca'l; els seus canvis continuen allà.\n\
             - Corregir l'últim commit, si no l'has pujat: marca `Esmena l'últim commit`.\n\
             - Desfer un commit ja pujat: Reverteix en crea un altre que fa el contrari.\n\
             - Tornar a un punt anterior: Reset. Soft conserva els canvis preparats, mixed els deixa sense preparar i hard els esborra.\n\
             - Apartar el que tens a mitges: Stash ho desa i ho recuperes després.",
            "- Unstage a file: untick it; its changes are still there.\n\
             - Fix the last commit, if you haven't pushed it: tick `Amend last commit`.\n\
             - Undo a commit already pushed: Revert creates another that does the opposite.\n\
             - Go back to an earlier point: Reset. Soft keeps the changes staged, mixed leaves them unstaged and hard deletes them.\n\
             - Put aside what is half done: Stash keeps it and you get it back later.",
        ),
    ),
    topic(
        Text::new(
            "Diferencias, blame e historia de un archivo",
            "Diferències, blame i història d'un fitxer",
            "Diffs, blame and the history of a file",
        ),
        Text::new(
            "El diff puede verse unificado o en dos columnas, con las palabras cambiadas marcadas.\n\
             - Puedes ignorar los espacios y pedir más o menos contexto.\n\
             - Arrastra para elegir texto y Ctrl+C para copiarlo.\n\
             - De las imágenes se ve el antes y el después.\n\
             - El clic derecho en un archivo tiene Blame (quién cambió cada línea y cuándo) y su historia.",
            "El diff es pot veure unificat o en dues columnes, amb les paraules canviades marcades.\n\
             - Pots ignorar els espais i demanar més o menys context.\n\
             - Arrossega per triar text i Ctrl+C per copiar-lo.\n\
             - De les imatges es veu l'abans i el després.\n\
             - El clic dret en un fitxer té Blame (qui va canviar cada línia i quan) i la seva història.",
            "A diff can be seen unified or side by side, with the changed words marked.\n\
             - You can ignore whitespace and ask for more or less context.\n\
             - Drag to choose text and Ctrl+C to copy it.\n\
             - Images show before and after.\n\
             - A right click on a file has Blame (who changed each line and when) and its history.",
        ),
    ),
    topic(
        Text::new(
            "Etiquetas, remotos y submódulos",
            "Etiquetes, remots i submòduls",
            "Tags, remotes and submodules",
        ),
        Text::new(
            "- Una etiqueta pone nombre a un commit, por ejemplo `v1.2.0`. Hay que subirla: al crearla puedes marcarlo.\n\
             - Un remoto es la dirección de un servidor; un repositorio puede tener varios.\n\
             - Un submódulo es otro repositorio dentro del tuyo, fijado en un commit concreto. Actualizar lo deja en el que toca.\n\
             - Git LFS guarda aparte los archivos grandes: di qué tipos sigue.\n\
             - git-flow crea y termina ramas de feature, release y hotfix con sus pasos.",
            "- Una etiqueta posa nom a un commit, per exemple `v1.2.0`. S'ha de pujar: en crear-la ho pots marcar.\n\
             - Un remot és l'adreça d'un servidor; un repositori en pot tenir diversos.\n\
             - Un submòdul és un altre repositori dins del teu, fixat en un commit concret. Actualitzar-lo el deixa en el que toca.\n\
             - Git LFS desa a part els fitxers grans: digues quins tipus segueix.\n\
             - git-flow crea i acaba branques de feature, release i hotfix amb els seus passos.",
            "- A tag names a commit, for example `v1.2.0`. It has to be pushed: you can tick that when creating it.\n\
             - A remote is the address of a server; a repository can have several.\n\
             - A submodule is another repository inside yours, fixed at one commit. Updating leaves it at the right one.\n\
             - Git LFS keeps large files apart: say which types it tracks.\n\
             - git-flow creates and finishes feature, release and hotfix branches with their steps.",
        ),
    ),
    topic(
        Text::new(
            "Cuentas, claves SSH y contraseñas",
            "Comptes, claus SSH i contrasenyes",
            "Accounts, SSH keys and passwords",
        ),
        Text::new(
            "ThunderGit no guarda contraseñas por su cuenta: las pide git, y las recuerda su gestor de credenciales.\n\
             - En Ajustes › Cuentas añades GitHub o GitLab con un token; se abre la página que lo crea con los permisos ya marcados. El token va al almacén de credenciales del sistema.\n\
             - En Ajustes › Claves SSH creas una clave, la subes a tu cuenta con un clic y pruebas la conexión.\n\
             - Una rama puede abrir su pull request (merge request en GitLab) en el navegador.",
            "ThunderGit no desa contrasenyes pel seu compte: les demana git, i les recorda el seu gestor de credencials.\n\
             - A Configuració › Comptes afegeixes GitHub o GitLab amb un token; s'obre la pàgina que el crea amb els permisos ja marcats. El token va al magatzem de credencials del sistema.\n\
             - A Configuració › Claus SSH crees una clau, la puges al teu compte amb un clic i proves la connexió.\n\
             - Una branca pot obrir la seva pull request (merge request a GitLab) al navegador.",
            "ThunderGit keeps no passwords of its own: git asks for them and its credential manager remembers them.\n\
             - In Settings › Accounts you add GitHub or GitLab with a token; the page that creates it opens with the scopes already ticked. The token goes to the system's credential store.\n\
             - In Settings › SSH keys you create a key, upload it to your account in one click and test the connection.\n\
             - A branch can open its pull request (merge request on GitLab) in the browser.",
        ),
    ),
    topic(
        Text::new(
            "Terminal, acciones propias y ajustes",
            "Terminal, accions pròpies i configuració",
            "Terminal, your own actions and settings",
        ),
        Text::new(
            "- El botón Terminal abre Git Bash, Windows Terminal, PowerShell o cmd en el repositorio, y Explorador su carpeta.\n\
             - En Ajustes › Acciones creas comandos propios que reciben el commit, el archivo o la rama elegidos.\n\
             - En Ajustes › Git eliges qué git se usa y tu nombre y correo para los commits.\n\
             - Los hooks del repositorio se ejecutan siempre; si uno falla, ves lo que ha dicho.\n\
             - F5 vuelve a leer el repositorio y F1 enseña los atajos.",
            "- El botó Terminal obre Git Bash, Windows Terminal, PowerShell o cmd al repositori, i Explorador la seva carpeta.\n\
             - A Configuració › Accions crees ordres pròpies que reben el commit, el fitxer o la branca triats.\n\
             - A Configuració › Git tries quin git es fa servir i el teu nom i correu per als commits.\n\
             - Els hooks del repositori s'executen sempre; si un falla, veus el que ha dit.\n\
             - F5 torna a llegir el repositori i F1 ensenya les dreceres.",
            "- The Terminal button opens Git Bash, Windows Terminal, PowerShell or cmd in the repository, and Explorer its folder.\n\
             - In Settings › Actions you create your own commands, which get the chosen commit, file or branch.\n\
             - In Settings › Git you choose which git is used and your name and email for commits.\n\
             - The repository's hooks always run; if one fails, you see what it said.\n\
             - F5 reads the repository again and F1 shows the shortcuts.",
        ),
    ),
];

/// With this many results or fewer, a search shows them already open.
const OPEN_RESULTS: usize = 3;

#[derive(Default)]
pub struct Help {
    query: String,
    /// The topic open.
    open: Option<usize>,
}

impl Help {
    pub fn ui(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        ui.label(RichText::new(tr(i18n::HELP_INTRO)).color(p.muted));
        ui.add_space(8.0);
        let width = ui.available_width();
        controls::search_field(ui, &mut self.query, tr(i18n::HELP_SEARCH), width);
        ui.add_space(8.0);
        let found = matching(&self.query);
        if found.is_empty() {
            ui.label(RichText::new(tr(i18n::NO_MATCHES)).color(p.muted));
        }
        let searched = !self.query.trim().is_empty() && found.len() <= OPEN_RESULTS;
        for i in found {
            let topic = &TOPICS[i];
            let open = searched || self.open == Some(i);
            controls::card(ui, |ui| {
                ui.set_width(ui.available_width());
                let color = if open { p.accent_ink } else { p.ink };
                let size = vec2(ui.available_width(), 22.0);
                let (rect, row) = ui.allocate_exact_size(size, Sense::click());
                row.widget_info(|| WidgetInfo::labeled(Role::Button, true, tr(topic.title)));
                let galley = ui.painter().layout_no_wrap(
                    tr(topic.title).to_owned(),
                    theme::semibold(14.0),
                    color,
                );
                let at = rect.left_center() - vec2(0.0, galley.size().y / 2.0);
                ui.painter().galley(at, galley, color);
                let icon = if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                };
                let place =
                    Rect::from_center_size(rect.right_center() - vec2(8.0, 0.0), vec2(16.0, 16.0));
                icons::paint(ui.painter(), place, icon, p.muted);
                if row.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    self.open = (!open).then_some(i);
                }
                if open {
                    ui.add_space(4.0);
                    body(ui, tr(topic.body));
                }
            });
            ui.add_space(6.0);
        }
    }
}

/// The topics with every word of `query`, in the language of the window.
fn matching(query: &str) -> Vec<usize> {
    let query = fold(query);
    TOPICS
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            let text = fold(&format!("{} {}", tr(t.title), tr(t.body)));
            query.split_whitespace().all(|w| text.contains(w))
        })
        .map(|(i, _)| i)
        .collect()
}

fn body(ui: &mut Ui, text: &str) {
    ui.spacing_mut().item_spacing.y = 5.0;
    for line in text.split('\n') {
        match line.strip_prefix("- ") {
            Some(item) => {
                ui.horizontal_top(|ui| {
                    ui.label(RichText::new("•").color(palette(ui).muted));
                    paragraph(ui, item);
                });
            }
            None => paragraph(ui, line),
        }
    }
}

fn paragraph(ui: &mut Ui, line: &str) {
    let p = palette(ui);
    let mut job = LayoutJob::default();
    job.wrap.max_width = ui.available_width();
    for (i, piece) in line.split('`').enumerate() {
        let format = if i % 2 == 1 {
            TextFormat {
                background: p.hover,
                ..TextFormat::simple(theme::mono(), p.ink)
            }
        } else {
            TextFormat::simple(theme::body(), p.ink)
        };
        job.append(piece, 0.0, format);
    }
    ui.add(Label::new(job).wrap());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_are_whole_in_the_three_languages() {
        for t in TOPICS {
            for (title, body) in [
                (t.title.es, t.body.es),
                (t.title.ca, t.body.ca),
                (t.title.en, t.body.en),
            ] {
                assert!(!title.is_empty() && !body.is_empty());
                assert_eq!(body.matches('`').count() % 2, 0, "{title}");
            }
            let items = |s: &str| s.matches("- ").count();
            assert_eq!(items(t.body.es), items(t.body.ca), "{}", t.title.es);
            assert_eq!(items(t.body.es), items(t.body.en), "{}", t.title.es);
        }
    }

    #[test]
    fn the_search_ignores_case_and_accents() {
        assert_eq!(matching("").len(), TOPICS.len());
        let first = tr(TOPICS[0].title).to_uppercase();
        assert!(matching(&first).contains(&0));
        assert!(matching("zzzz").is_empty());
    }
}
