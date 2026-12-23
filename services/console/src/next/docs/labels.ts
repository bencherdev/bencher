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
