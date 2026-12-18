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
