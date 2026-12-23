import { Language } from "../../i18n/ui";

/** A label of the docs' chrome, in each locale. */
type Label = Readonly<Record<Language, string>>;

const label = (strings: Label) => (lang: Language) => strings[lang];

export const onThisPage = label({
	[Language.en]: "On this page",
	[Language.de]: "Auf dieser Seite",
	[Language.es]: "En esta página",
	[Language.fr]: "Sur cette page",
	[Language.ja]: "このページの内容",
	[Language.ko]: "이 페이지의 내용",
	[Language.pt]: "Nesta página",
	[Language.ru]: "На этой странице",
	[Language.zh]: "本页内容",
});

export const done = label({
	[Language.en]: "Done",
	[Language.de]: "Fertig",
	[Language.es]: "Listo",
	[Language.fr]: "Terminé",
	[Language.ja]: "完了",
	[Language.ko]: "완료",
	[Language.pt]: "Concluído",
	[Language.ru]: "Готово",
	[Language.zh]: "完成",
});

export const docsLabel = label({
	[Language.en]: "Docs",
	[Language.de]: "Dokumentation",
	[Language.es]: "Documentación",
	[Language.fr]: "Documentation",
	[Language.ja]: "ドキュメント",
	[Language.ko]: "문서",
	[Language.pt]: "Documentação",
	[Language.ru]: "Документация",
	[Language.zh]: "文档",
});

export const skipToContent = label({
	[Language.en]: "Skip to content",
	[Language.de]: "Zum Inhalt springen",
	[Language.es]: "Saltar al contenido",
	[Language.fr]: "Aller au contenu",
	[Language.ja]: "コンテンツへスキップ",
	[Language.ko]: "본문으로 건너뛰기",
	[Language.pt]: "Pular para o conteúdo",
	[Language.ru]: "Перейти к содержимому",
	[Language.zh]: "跳到内容",
});

export const linkToSection = label({
	[Language.en]: "Link to this section",
	[Language.de]: "Link zu diesem Abschnitt",
	[Language.es]: "Enlace a esta sección",
	[Language.fr]: "Lien vers cette section",
	[Language.ja]: "このセクションへのリンク",
	[Language.ko]: "이 섹션으로 연결",
	[Language.pt]: "Link para esta seção",
	[Language.ru]: "Ссылка на этот раздел",
	[Language.zh]: "链接到本节",
});

export const learn = label({
	[Language.en]: "Learn",
	[Language.de]: "Lernen",
	[Language.es]: "Aprender",
	[Language.fr]: "Apprendre",
	[Language.ja]: "学ぶ",
	[Language.ko]: "배우기",
	[Language.pt]: "Aprender",
	[Language.ru]: "Обучение",
	[Language.zh]: "学习",
});

export const getStarted = label({
	[Language.en]: "Get started",
	[Language.de]: "Erste Schritte",
	[Language.es]: "Primeros pasos",
	[Language.fr]: "Premiers pas",
	[Language.ja]: "はじめに",
	[Language.ko]: "시작하기",
	[Language.pt]: "Primeiros passos",
	[Language.ru]: "Начало работы",
	[Language.zh]: "入门",
});

export const guides = label({
	[Language.en]: "Guides",
	[Language.de]: "Anleitungen",
	[Language.es]: "Guías",
	[Language.fr]: "Guides",
	[Language.ja]: "ガイド",
	[Language.ko]: "가이드",
	[Language.pt]: "Guias",
	[Language.ru]: "Руководства",
	[Language.zh]: "指南",
});

export const concepts = label({
	[Language.en]: "Concepts",
	[Language.de]: "Konzepte",
	[Language.es]: "Conceptos",
	[Language.fr]: "Concepts",
	[Language.ja]: "コンセプト",
	[Language.ko]: "개념",
	[Language.pt]: "Conceitos",
	[Language.ru]: "Концепции",
	[Language.zh]: "概念",
});

export const agents = label({
	[Language.en]: "Agents",
	[Language.de]: "Agenten",
	[Language.es]: "Agentes",
	[Language.fr]: "Agents",
	[Language.ja]: "エージェント",
	[Language.ko]: "에이전트",
	[Language.pt]: "Agentes",
	[Language.ru]: "Агенты",
	[Language.zh]: "智能体",
});

export const talks = label({
	[Language.en]: "Talks",
	[Language.de]: "Vorträge",
	[Language.es]: "Charlas",
	[Language.fr]: "Conférences",
	[Language.ja]: "講演",
	[Language.ko]: "발표",
	[Language.pt]: "Palestras",
	[Language.ru]: "Доклады",
	[Language.zh]: "演讲",
});

export const signedUp = label({
	[Language.en]: "You are signed up for Bencher Cloud",
	[Language.de]: "Sie sind für Bencher Cloud angemeldet",
	[Language.es]: "Estás registrado en Bencher Cloud",
	[Language.fr]: "Vous êtes inscrit à Bencher Cloud",
	[Language.ja]: "Bencher Cloud にサインアップしています",
	[Language.ko]: "Bencher Cloud에 가입되어 있습니다",
	[Language.pt]: "Você está inscrito no Bencher Cloud",
	[Language.ru]: "Вы зарегистрированы в Bencher Cloud",
	[Language.zh]: "您已注册 Bencher Cloud",
});

/** The Bencher CLI's command for an API operation; a name, the same in every locale. */
export const bencherCli = label({
	[Language.en]: "Bencher CLI",
	[Language.de]: "Bencher CLI",
	[Language.es]: "Bencher CLI",
	[Language.fr]: "Bencher CLI",
	[Language.ja]: "Bencher CLI",
	[Language.ko]: "Bencher CLI",
	[Language.pt]: "Bencher CLI",
	[Language.ru]: "Bencher CLI",
	[Language.zh]: "Bencher CLI",
});

export const apiRun = label({
	[Language.en]: "Run",
	[Language.de]: "Lauf",
	[Language.es]: "Ejecución",
	[Language.fr]: "Exécution",
	[Language.ja]: "実行",
	[Language.ko]: "실행",
	[Language.pt]: "Execução",
	[Language.ru]: "Запуск",
	[Language.zh]: "运行",
});

export const apiOrganizations = label({
	[Language.en]: "Organizations",
	[Language.de]: "Organisationen",
	[Language.es]: "Organizaciones",
	[Language.fr]: "Organisations",
	[Language.ja]: "組織",
	[Language.ko]: "조직",
	[Language.pt]: "Organizações",
	[Language.ru]: "Организации",
	[Language.zh]: "组织",
});

export const apiProjects = label({
	[Language.en]: "Projects",
	[Language.de]: "Projekte",
	[Language.es]: "Proyectos",
	[Language.fr]: "Projets",
	[Language.ja]: "プロジェクト",
	[Language.ko]: "프로젝트",
	[Language.pt]: "Projetos",
	[Language.ru]: "Проекты",
	[Language.zh]: "项目",
});

export const apiUsers = label({
	[Language.en]: "Users",
	[Language.de]: "Benutzer",
	[Language.es]: "Usuarios",
	[Language.fr]: "Utilisateurs",
	[Language.ja]: "ユーザー",
	[Language.ko]: "사용자",
	[Language.pt]: "Usuários",
	[Language.ru]: "Пользователи",
	[Language.zh]: "用户",
});

export const apiServer = label({
	[Language.en]: "Server",
	[Language.de]: "Server",
	[Language.es]: "Servidor",
	[Language.fr]: "Serveur",
	[Language.ja]: "サーバー",
	[Language.ko]: "서버",
	[Language.pt]: "Servidor",
	[Language.ru]: "Сервер",
	[Language.zh]: "服务器",
});

export const copy = label({
	[Language.en]: "Copy",
	[Language.de]: "Kopieren",
	[Language.es]: "Copiar",
	[Language.fr]: "Copier",
	[Language.ja]: "コピー",
	[Language.ko]: "복사",
	[Language.pt]: "Copiar",
	[Language.ru]: "Копировать",
	[Language.zh]: "复制",
});

export const copied = label({
	[Language.en]: "Copied",
	[Language.de]: "Kopiert",
	[Language.es]: "Copiado",
	[Language.fr]: "Copié",
	[Language.ja]: "コピーしました",
	[Language.ko]: "복사됨",
	[Language.pt]: "Copiado",
	[Language.ru]: "Скопировано",
	[Language.zh]: "已复制",
});

export const operatingSystem = label({
	[Language.en]: "Operating system",
	[Language.de]: "Betriebssystem",
	[Language.es]: "Sistema operativo",
	[Language.fr]: "Système d'exploitation",
	[Language.ja]: "オペレーティングシステム",
	[Language.ko]: "운영 체제",
	[Language.pt]: "Sistema operacional",
	[Language.ru]: "Операционная система",
	[Language.zh]: "操作系统",
});

export const unixLike = label({
	[Language.en]: "Linux, Mac, & Unix",
	[Language.de]: "Linux, Mac und Unix",
	[Language.es]: "Linux, Mac y Unix",
	[Language.fr]: "Linux, Mac et Unix",
	[Language.ja]: "Linux、Mac、Unix",
	[Language.ko]: "Linux, Mac 및 Unix",
	[Language.pt]: "Linux, Mac e Unix",
	[Language.ru]: "Linux, Mac и Unix",
	[Language.zh]: "Linux、Mac 和 Unix",
});

export const otherSystem = label({
	[Language.en]: "Other",
	[Language.de]: "Andere",
	[Language.es]: "Otro",
	[Language.fr]: "Autre",
	[Language.ja]: "その他",
	[Language.ko]: "기타",
	[Language.pt]: "Outro",
	[Language.ru]: "Другое",
	[Language.zh]: "其他",
});

export const clear = label({
	[Language.en]: "Clear",
	[Language.de]: "Zurücksetzen",
	[Language.es]: "Borrar",
	[Language.fr]: "Effacer",
	[Language.ja]: "クリア",
	[Language.ko]: "지우기",
	[Language.pt]: "Limpar",
	[Language.ru]: "Сбросить",
	[Language.zh]: "清除",
});

export const all = label({
	[Language.en]: "All",
	[Language.de]: "Alle",
	[Language.es]: "Todo",
	[Language.fr]: "Tout",
	[Language.ja]: "すべて",
	[Language.ko]: "전체",
	[Language.pt]: "Tudo",
	[Language.ru]: "Все",
	[Language.zh]: "全部",
});

export const copyPrompt = label({
	[Language.en]: "Copy prompt",
	[Language.de]: "Prompt kopieren",
	[Language.es]: "Copiar prompt",
	[Language.fr]: "Copier le prompt",
	[Language.ja]: "プロンプトをコピー",
	[Language.ko]: "프롬프트 복사",
	[Language.pt]: "Copiar prompt",
	[Language.ru]: "Копировать промпт",
	[Language.zh]: "复制提示词",
});

export const promptActions = label({
	[Language.en]: "More prompt actions",
	[Language.de]: "Weitere Prompt-Aktionen",
	[Language.es]: "Más acciones del prompt",
	[Language.fr]: "Autres actions du prompt",
	[Language.ja]: "その他のプロンプト操作",
	[Language.ko]: "프롬프트 작업 더 보기",
	[Language.pt]: "Mais ações do prompt",
	[Language.ru]: "Другие действия с промптом",
	[Language.zh]: "更多提示词操作",
});

export const connectMcp = label({
	[Language.en]: "Connect the MCP",
	[Language.de]: "MCP verbinden",
	[Language.es]: "Conectar el MCP",
	[Language.fr]: "Connecter le MCP",
	[Language.ja]: "MCP を接続",
	[Language.ko]: "MCP 연결",
	[Language.pt]: "Conectar o MCP",
	[Language.ru]: "Подключить MCP",
	[Language.zh]: "连接 MCP",
});

export const language = label({
	[Language.en]: "Language",
	[Language.de]: "Sprache",
	[Language.es]: "Idioma",
	[Language.fr]: "Langue",
	[Language.ja]: "言語",
	[Language.ko]: "언어",
	[Language.pt]: "Idioma",
	[Language.ru]: "Язык",
	[Language.zh]: "语言",
});

export const lastModified = label({
	[Language.en]: "Last modified",
	[Language.de]: "Zuletzt geändert",
	[Language.es]: "Última modificación",
	[Language.fr]: "Dernière modification",
	[Language.ja]: "最終更新",
	[Language.ko]: "마지막 수정",
	[Language.pt]: "Última modificação",
	[Language.ru]: "Последнее изменение",
	[Language.zh]: "最后修改",
});

export const editOnGitHub = label({
	[Language.en]: "Edit on GitHub",
	[Language.de]: "Auf GitHub bearbeiten",
	[Language.es]: "Editar en GitHub",
	[Language.fr]: "Modifier sur GitHub",
	[Language.ja]: "GitHub で編集",
	[Language.ko]: "GitHub에서 편집",
	[Language.pt]: "Editar no GitHub",
	[Language.ru]: "Редактировать на GitHub",
	[Language.zh]: "在 GitHub 上编辑",
});

export const searchLabel = label({
	[Language.en]: "Search",
	[Language.de]: "Suchen",
	[Language.es]: "Buscar",
	[Language.fr]: "Rechercher",
	[Language.ja]: "検索",
	[Language.ko]: "검색",
	[Language.pt]: "Pesquisar",
	[Language.ru]: "Поиск",
	[Language.zh]: "搜索",
});

export const close = label({
	[Language.en]: "Close",
	[Language.de]: "Schließen",
	[Language.es]: "Cerrar",
	[Language.fr]: "Fermer",
	[Language.ja]: "閉じる",
	[Language.ko]: "닫기",
	[Language.pt]: "Fechar",
	[Language.ru]: "Закрыть",
	[Language.zh]: "关闭",
});

export const sectionFilter = label({
	[Language.en]: "Section",
	[Language.de]: "Bereich",
	[Language.es]: "Sección",
	[Language.fr]: "Section",
	[Language.ja]: "セクション",
	[Language.ko]: "섹션",
	[Language.pt]: "Seção",
	[Language.ru]: "Раздел",
	[Language.zh]: "分区",
});

export const results = label({
	[Language.en]: "Results",
	[Language.de]: "Ergebnisse",
	[Language.es]: "Resultados",
	[Language.fr]: "Résultats",
	[Language.ja]: "結果",
	[Language.ko]: "결과",
	[Language.pt]: "Resultados",
	[Language.ru]: "Результаты",
	[Language.zh]: "结果",
});

/** A guide's prompt for an agent: `{url}` is the page's address, which the browser fills in, and `{task}` the guide's. */
export const promptSentence = label({
	[Language.en]: "Read {url} and follow it in this repository: {task}.",
	[Language.de]: "Lies {url} und setze es in diesem Repository um: {task}.",
	[Language.es]: "Lee {url} y síguelo en este repositorio: {task}.",
	[Language.fr]: "Lis {url} et applique-le dans ce dépôt : {task}.",
	[Language.ja]:
		"{url} を読み、このリポジトリでその手順に従ってください：{task}。",
	[Language.ko]:
		"{url}을(를) 읽고 이 저장소에서 그대로 따라 해 주세요: {task}.",
	[Language.pt]: "Leia {url} e siga-o neste repositório: {task}.",
	[Language.ru]: "Прочитай {url} и выполни это в этом репозитории: {task}.",
	[Language.zh]: "阅读 {url}，并在此仓库中按其操作：{task}。",
});
