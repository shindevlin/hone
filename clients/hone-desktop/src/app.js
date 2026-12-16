// The app's bar and words, on the dashboard page (instead of the website's nav.js) and on computer.html.
"use strict";
window.HONE_API = "https://honemesh.net/chain";
const HONE_APP_T = {
  en: { dashboard: "dashboard", computer: "this computer", title: "add this computer", intro: "the app checks this computer, downloads the signed hone miner and sets it up in the background. the miner runs without this app. the app only shows how it is doing.",
    processor: "processor", memory: "memory", disk: "free disk space", graphics: "graphics", none: "none found", checking: "checking this computer…",
    role: "what should it do?", clock: "keep time", clockSub: "light work. any computer can do it.", storage: "store data", storageSub: "offers free disk space. it keeps time too.", inference: "ai work", inferenceSub: "needs a graphics card with 8 GB or more. it keeps time too.", best: "fits best",
    account: "it will earn for {name}.", noAccount: "first choose your username on the dashboard.", add: "download and install", adding: "downloading and checking…",
    running: "the miner is running.", off: "the miner is installed, but switched off.", details: "version {version}, for {name}", other: "hone already runs on this computer, set up another way. the app leaves it alone.",
    link: "link it to your username", noLink: "you will approve this computer in the phone app with a one-time code. that does not exist yet, so the miner stays off until it does.",
    noRelease: "hone has not published a signed miner yet, so nothing was installed.", noBuild: "there is no hone miner for this kind of computer yet. nothing was installed.", notSigned: "the download is not signed by hone. nothing was installed.", badFile: "the download does not match the signed release. nothing was installed.", offline: "honemesh.net can't be reached right now. try again in a minute.", already: "hone is already on this computer. nothing was changed.", badName: "that is not a hone username.", failed: "that did not work: {why}" },
  es: { dashboard: "panel", computer: "este equipo", title: "añadir este equipo", intro: "la app revisa este equipo, descarga el minero firmado de hone y lo deja instalado en segundo plano. el minero funciona sin esta app. la app solo muestra cómo va.",
    processor: "procesador", memory: "memoria", disk: "espacio libre en disco", graphics: "gráfica", none: "ninguna", checking: "revisando este equipo…",
    role: "¿qué debe hacer?", clock: "marcar el tiempo", clockSub: "trabajo ligero. sirve cualquier equipo.", storage: "guardar datos", storageSub: "ofrece espacio libre en disco. también marca el tiempo.", inference: "trabajo de ia", inferenceSub: "necesita una tarjeta gráfica de 8 GB o más. también marca el tiempo.", best: "lo más adecuado",
    account: "ganará para {name}.", noAccount: "primero elige tu nombre de usuario en el panel.", add: "descargar e instalar", adding: "descargando y comprobando…",
    running: "el minero está en marcha.", off: "el minero está instalado, pero apagado.", details: "versión {version}, para {name}", other: "hone ya funciona en este equipo, instalado de otra forma. la app no lo toca.",
    link: "vincularlo a tu nombre de usuario", noLink: "aprobarás este equipo en la app del teléfono con un código de un solo uso. eso aún no existe, así que el minero seguirá apagado hasta entonces.",
    noRelease: "hone aún no ha publicado un minero firmado, así que no se instaló nada.", noBuild: "aún no hay minero de hone para este tipo de equipo. no se instaló nada.", notSigned: "la descarga no está firmada por hone. no se instaló nada.", badFile: "la descarga no coincide con la versión firmada. no se instaló nada.", offline: "no se puede conectar con honemesh.net ahora. inténtalo en un minuto.", already: "hone ya está en este equipo. no se cambió nada.", badName: "ese no es un nombre de usuario de hone.", failed: "no ha funcionado: {why}" },
  pt: { dashboard: "painel", computer: "este computador", title: "adicionar este computador", intro: "o app verifica este computador, baixa o minerador assinado da hone e o instala em segundo plano. o minerador funciona sem este app. o app só mostra como ele está.",
    processor: "processador", memory: "memória", disk: "espaço livre em disco", graphics: "placa de vídeo", none: "nenhuma", checking: "verificando este computador…",
    role: "o que ele deve fazer?", clock: "marcar o tempo", clockSub: "trabalho leve. qualquer computador serve.", storage: "guardar dados", storageSub: "oferece espaço livre em disco. também marca o tempo.", inference: "trabalho de ia", inferenceSub: "precisa de placa de vídeo com 8 GB ou mais. também marca o tempo.", best: "mais indicado",
    account: "ele vai ganhar para {name}.", noAccount: "primeiro escolha seu nome de usuário no painel.", add: "baixar e instalar", adding: "baixando e conferindo…",
    running: "o minerador está funcionando.", off: "o minerador está instalado, mas desligado.", details: "versão {version}, para {name}", other: "a hone já funciona neste computador, instalada de outro jeito. o app não mexe nela.",
    link: "vincular ao seu nome de usuário", noLink: "você vai aprovar este computador no app do celular com um código de uso único. isso ainda não existe, então o minerador fica desligado até lá.",
    noRelease: "a hone ainda não publicou um minerador assinado, então nada foi instalado.", noBuild: "ainda não há minerador da hone para este tipo de computador. nada foi instalado.", notSigned: "o download não está assinado pela hone. nada foi instalado.", badFile: "o download não corresponde à versão assinada. nada foi instalado.", offline: "não dá para acessar honemesh.net agora. tente de novo em um minuto.", already: "a hone já está neste computador. nada foi alterado.", badName: "esse não é um nome de usuário da hone.", failed: "não funcionou: {why}" },
  fr: { dashboard: "tableau de bord", computer: "cet ordinateur", title: "ajouter cet ordinateur", intro: "l'app examine cet ordinateur, télécharge le mineur hone signé et l'installe en arrière-plan. le mineur tourne sans cette app. l'app montre seulement comment il va.",
    processor: "processeur", memory: "mémoire", disk: "espace disque libre", graphics: "carte graphique", none: "aucune", checking: "examen de cet ordinateur…",
    role: "que doit-il faire ?", clock: "donner l'heure", clockSub: "travail léger. tout ordinateur convient.", storage: "stocker des données", storageSub: "offre de l'espace disque libre. il donne aussi l'heure.", inference: "travail d'ia", inferenceSub: "demande une carte graphique de 8 Go ou plus. il donne aussi l'heure.", best: "le plus adapté",
    account: "il gagnera pour {name}.", noAccount: "choisis d'abord ton nom d'utilisateur sur le tableau de bord.", add: "télécharger et installer", adding: "téléchargement et vérification…",
    running: "le mineur tourne.", off: "le mineur est installé, mais éteint.", details: "version {version}, pour {name}", other: "hone tourne déjà sur cet ordinateur, installé autrement. l'app n'y touche pas.",
    link: "le lier à ton nom d'utilisateur", noLink: "tu approuveras cet ordinateur dans l'app du téléphone avec un code à usage unique. cela n'existe pas encore, donc le mineur reste éteint d'ici là.",
    noRelease: "hone n'a pas encore publié de mineur signé, donc rien n'a été installé.", noBuild: "il n'y a pas encore de mineur hone pour ce type d'ordinateur. rien n'a été installé.", notSigned: "le téléchargement n'est pas signé par hone. rien n'a été installé.", badFile: "le téléchargement ne correspond pas à la version signée. rien n'a été installé.", offline: "honemesh.net est injoignable pour l'instant. réessaie dans une minute.", already: "hone est déjà sur cet ordinateur. rien n'a été modifié.", badName: "ce n'est pas un nom d'utilisateur hone.", failed: "ça n'a pas marché : {why}" },
  de: { dashboard: "Übersicht", computer: "dieser Computer", title: "diesen Computer hinzufügen", intro: "die App prüft diesen Computer, lädt den signierten hone-Miner und richtet ihn im Hintergrund ein. der Miner läuft ohne diese App. die App zeigt nur, wie es ihm geht.",
    processor: "Prozessor", memory: "Arbeitsspeicher", disk: "freier Speicherplatz", graphics: "Grafikkarte", none: "keine gefunden", checking: "dieser Computer wird geprüft…",
    role: "was soll er tun?", clock: "Zeit geben", clockSub: "leichte Arbeit. jeder Computer kann das.", storage: "Daten speichern", storageSub: "bietet freien Speicherplatz an. gibt auch die Zeit.", inference: "KI-Arbeit", inferenceSub: "braucht eine Grafikkarte mit mindestens 8 GB. gibt auch die Zeit.", best: "passt am besten",
    account: "er verdient für {name}.", noAccount: "wähle zuerst deinen Benutzernamen in der Übersicht.", add: "herunterladen und installieren", adding: "wird geladen und geprüft…",
    running: "der Miner läuft.", off: "der Miner ist installiert, aber ausgeschaltet.", details: "Version {version}, für {name}", other: "hone läuft auf diesem Computer schon, anders eingerichtet. die App lässt es in Ruhe.",
    link: "mit deinem Benutzernamen verbinden", noLink: "du bestätigst diesen Computer in der Handy-App mit einem Einmalcode. das gibt es noch nicht, darum bleibt der Miner bis dahin aus.",
    noRelease: "hone hat noch keinen signierten Miner veröffentlicht, darum wurde nichts installiert.", noBuild: "für diese Art Computer gibt es noch keinen hone-Miner. nichts wurde installiert.", notSigned: "der Download ist nicht von hone signiert. nichts wurde installiert.", badFile: "der Download passt nicht zur signierten Version. nichts wurde installiert.", offline: "honemesh.net ist gerade nicht erreichbar. versuch es in einer Minute noch einmal.", already: "hone ist schon auf diesem Computer. nichts wurde geändert.", badName: "das ist kein hone-Benutzername.", failed: "das hat nicht geklappt: {why}" },
  zh: { dashboard: "仪表盘", computer: "这台电脑", title: "添加这台电脑", intro: "应用会检查这台电脑，下载经过签名的 hone 矿工程序，并在后台安装好。矿工程序不依赖本应用运行，本应用只显示它的状态。",
    processor: "处理器", memory: "内存", disk: "可用磁盘空间", graphics: "显卡", none: "未找到", checking: "正在检查这台电脑…",
    role: "让它做什么？", clock: "计时", clockSub: "工作很轻，任何电脑都可以。", storage: "存储数据", storageSub: "提供空闲磁盘空间，同时也计时。", inference: "ai 工作", inferenceSub: "需要 8 GB 或以上显存的显卡，同时也计时。", best: "最合适",
    account: "收益归 {name}。", noAccount: "请先在仪表盘上选择你的用户名。", add: "下载并安装", adding: "正在下载并校验…",
    running: "矿工程序正在运行。", off: "矿工程序已安装，但处于关闭状态。", details: "版本 {version}，账户 {name}", other: "这台电脑上已经有以其他方式安装的 hone，本应用不会改动它。",
    link: "关联到你的用户名", noLink: "以后你可以在手机应用中用一次性代码批准这台电脑。这个功能还没有，所以在那之前矿工程序会保持关闭。",
    noRelease: "hone 还没有发布经过签名的矿工程序，所以没有安装任何东西。", noBuild: "还没有适用于这类电脑的 hone 矿工程序，没有安装任何东西。", notSigned: "下载的文件没有 hone 的签名，没有安装任何东西。", badFile: "下载的文件与签名版本不符，没有安装任何东西。", offline: "现在无法连接 honemesh.net，请过一分钟再试。", already: "这台电脑上已经有 hone，没有做任何改动。", badName: "这不是 hone 用户名。", failed: "没有成功：{why}" },
  ar: { dashboard: "لوحة المتابعة", computer: "هذا الحاسوب", title: "إضافة هذا الحاسوب", intro: "يفحص التطبيق هذا الحاسوب، وينزّل برنامج تعدين hone الموقّع، ويثبّته في الخلفية. يعمل برنامج التعدين دون هذا التطبيق، والتطبيق يعرض حالته فقط.",
    processor: "المعالج", memory: "الذاكرة", disk: "المساحة الحرة على القرص", graphics: "بطاقة الرسوميات", none: "لا توجد", checking: "جارٍ فحص هذا الحاسوب…",
    role: "ماذا سيفعل؟", clock: "ضبط الوقت", clockSub: "عمل خفيف يناسب أي حاسوب.", storage: "تخزين البيانات", storageSub: "يقدّم مساحة حرة على القرص، ويضبط الوقت أيضًا.", inference: "عمل الذكاء الاصطناعي", inferenceSub: "يحتاج إلى بطاقة رسوميات بذاكرة 8 غيغابايت أو أكثر، ويضبط الوقت أيضًا.", best: "الأنسب",
    account: "ستذهب الأرباح إلى {name}.", noAccount: "اختر أولًا اسم المستخدم في لوحة المتابعة.", add: "تنزيل وتثبيت", adding: "جارٍ التنزيل والتحقق…",
    running: "برنامج التعدين يعمل.", off: "برنامج التعدين مثبّت لكنه متوقف.", details: "الإصدار {version}، لحساب {name}", other: "يعمل hone على هذا الحاسوب بالفعل وقد ثُبّت بطريقة أخرى. لن يغيّره التطبيق.",
    link: "ربطه باسم المستخدم", noLink: "ستوافق على هذا الحاسوب من تطبيق الهاتف برمز يُستخدم مرة واحدة. هذا غير متوفر بعد، لذلك يبقى برنامج التعدين متوقفًا حتى يتوفر.",
    noRelease: "لم تنشر hone برنامج تعدين موقّعًا بعد، لذلك لم يُثبّت شيء.", noBuild: "لا يوجد بعد برنامج تعدين من hone لهذا النوع من الحواسيب. لم يُثبّت شيء.", notSigned: "الملف المنزّل غير موقّع من hone. لم يُثبّت شيء.", badFile: "الملف المنزّل لا يطابق الإصدار الموقّع. لم يُثبّت شيء.", offline: "لا يمكن الوصول إلى honemesh.net الآن. حاول بعد دقيقة.", already: "hone موجود على هذا الحاسوب بالفعل. لم يتغيّر شيء.", badName: "هذا ليس اسم مستخدم في hone.", failed: "لم ينجح ذلك: {why}" },
};
const honeLang = () => {
  let l; try { l = localStorage.getItem("hone.lang"); } catch { /* none kept */ }
  return HONE_APP_T[l] ? l : (navigator.languages || []).map(x => x.slice(0, 2).toLowerCase()).find(x => HONE_APP_T[x]) || "en";
};
const honeT = (k, vars = {}) => HONE_APP_T[honeLang()][k].replace(/\{(\w+)\}/g, (_, v) => vars[v]);
(() => {
  const style = document.createElement("style");
  style.textContent = `#app-bar { display: flex; gap: 6px; padding: 10px 20px; border-bottom: 1px solid #243044; }
    #app-bar a { color: #a7adb4; text-decoration: none; padding: 10px 14px; border-radius: 10px; }
    #app-bar a[aria-current] { color: #0e1420; background: #36d3a0; font-weight: 600; }`;
  const bar = document.createElement("nav");
  bar.id = "app-bar";
  for (const [key, href] of [["dashboard", "/dashboard.html"], ["computer", "/computer.html"]]) {
    const a = document.createElement("a");
    a.href = href; a.dataset.app = key;
    if (location.pathname === href) a.setAttribute("aria-current", "page");
    bar.append(a);
  }
  const words = () => bar.querySelectorAll("a").forEach(a => { a.textContent = honeT(a.dataset.app); });
  words();
  document.head.append(style); document.body.prepend(bar);
  document.addEventListener("change", e => { if (e.target.id === "lang") words(); });
})();
