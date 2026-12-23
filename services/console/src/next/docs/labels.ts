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

/** How a command is run. */
export const usage = label({
	[Language.en]: "Usage",
	[Language.de]: "Verwendung",
	[Language.es]: "Uso",
	[Language.fr]: "Utilisation",
	[Language.ja]: "使い方",
	[Language.ko]: "사용법",
	[Language.pt]: "Uso",
	[Language.ru]: "Использование",
	[Language.zh]: "用法",
});

/** A command's subcommands. */
export const subcommands = label({
	[Language.en]: "Subcommands",
	[Language.de]: "Unterbefehle",
	[Language.es]: "Subcomandos",
	[Language.fr]: "Sous-commandes",
	[Language.ja]: "サブコマンド",
	[Language.ko]: "하위 명령",
	[Language.pt]: "Subcomandos",
	[Language.ru]: "Подкоманды",
	[Language.zh]: "子命令",
});

/** The flags a command files under no heading. */
export const options = label({
	[Language.en]: "Options",
	[Language.de]: "Optionen",
	[Language.es]: "Opciones",
	[Language.fr]: "Options",
	[Language.ja]: "オプション",
	[Language.ko]: "옵션",
	[Language.pt]: "Opções",
	[Language.ru]: "Параметры",
	[Language.zh]: "选项",
});

/** The environment variable a flag reads. */
export const envVar = label({
	[Language.en]: "Env Var",
	[Language.de]: "Umgebungsvariable",
	[Language.es]: "Variable de entorno",
	[Language.fr]: "Variable d'environnement",
	[Language.ja]: "環境変数",
	[Language.ko]: "환경 변수",
	[Language.pt]: "Variável de ambiente",
	[Language.ru]: "Переменная окружения",
	[Language.zh]: "环境变量",
});

/** A flag's default. */
export const defaultValue = label({
	[Language.en]: "Default",
	[Language.de]: "Standard",
	[Language.es]: "Predeterminado",
	[Language.fr]: "Par défaut",
	[Language.ja]: "デフォルト",
	[Language.ko]: "기본값",
	[Language.pt]: "Padrão",
	[Language.ru]: "По умолчанию",
	[Language.zh]: "默认值",
});

/** The values a flag takes. */
export const possibleValues = label({
	[Language.en]: "Values",
	[Language.de]: "Werte",
	[Language.es]: "Valores",
	[Language.fr]: "Valeurs",
	[Language.ja]: "値",
	[Language.ko]: "값",
	[Language.pt]: "Valores",
	[Language.ru]: "Значения",
	[Language.zh]: "取值",
});

/** A flag the command requires. */
export const required = label({
	[Language.en]: "Required",
	[Language.de]: "Erforderlich",
	[Language.es]: "Obligatorio",
	[Language.fr]: "Obligatoire",
	[Language.ja]: "必須",
	[Language.ko]: "필수",
	[Language.pt]: "Obrigatório",
	[Language.ru]: "Обязательно",
	[Language.zh]: "必填",
});

/** A flag given more than once. */
export const repeatable = label({
	[Language.en]: "Repeatable",
	[Language.de]: "Wiederholbar",
	[Language.es]: "Repetible",
	[Language.fr]: "Répétable",
	[Language.ja]: "繰り返し可",
	[Language.ko]: "반복 가능",
	[Language.pt]: "Repetível",
	[Language.ru]: "Можно повторять",
	[Language.zh]: "可重复",
});

/** The CLI reference: a name, the same in every locale. */
export const cliLabel = label({
	[Language.en]: "CLI",
	[Language.de]: "CLI",
	[Language.es]: "CLI",
	[Language.fr]: "CLI",
	[Language.ja]: "CLI",
	[Language.ko]: "CLI",
	[Language.pt]: "CLI",
	[Language.ru]: "CLI",
	[Language.zh]: "CLI",
});

/** The error codes' reference. */
export const errorsLabel = label({
	[Language.en]: "Errors",
	[Language.de]: "Fehler",
	[Language.es]: "Errores",
	[Language.fr]: "Erreurs",
	[Language.ja]: "エラー",
	[Language.ko]: "오류",
	[Language.pt]: "Erros",
	[Language.ru]: "Ошибки",
	[Language.zh]: "错误",
});

/** What makes an error. */
export const cause = label({
	[Language.en]: "Cause",
	[Language.de]: "Ursache",
	[Language.es]: "Causa",
	[Language.fr]: "Cause",
	[Language.ja]: "原因",
	[Language.ko]: "원인",
	[Language.pt]: "Causa",
	[Language.ru]: "Причина",
	[Language.zh]: "原因",
});

/** How to fix an error. */
export const fix = label({
	[Language.en]: "Fix",
	[Language.de]: "Lösung",
	[Language.es]: "Solución",
	[Language.fr]: "Solution",
	[Language.ja]: "対処法",
	[Language.ko]: "해결 방법",
	[Language.pt]: "Solução",
	[Language.ru]: "Решение",
	[Language.zh]: "解决方法",
});

/** An error's code. */
export const code = label({
	[Language.en]: "Code",
	[Language.de]: "Code",
	[Language.es]: "Código",
	[Language.fr]: "Code",
	[Language.ja]: "コード",
	[Language.ko]: "코드",
	[Language.pt]: "Código",
	[Language.ru]: "Код",
	[Language.zh]: "代码",
});

/** The Bencher MCP tool for an API operation. */
export const mcpTool = label({
	[Language.en]: "MCP Tool",
	[Language.de]: "MCP-Werkzeug",
	[Language.es]: "Herramienta MCP",
	[Language.fr]: "Outil MCP",
	[Language.ja]: "MCP ツール",
	[Language.ko]: "MCP 도구",
	[Language.pt]: "Ferramenta MCP",
	[Language.ru]: "Инструмент MCP",
	[Language.zh]: "MCP 工具",
});

/** What an API operation answers. */
export const response = label({
	[Language.en]: "Response",
	[Language.de]: "Antwort",
	[Language.es]: "Respuesta",
	[Language.fr]: "Réponse",
	[Language.ja]: "レスポンス",
	[Language.ko]: "응답",
	[Language.pt]: "Resposta",
	[Language.ru]: "Ответ",
	[Language.zh]: "响应",
});

/** An API group's operations. */
export const operations = label({
	[Language.en]: "Operations",
	[Language.de]: "Operationen",
	[Language.es]: "Operaciones",
	[Language.fr]: "Opérations",
	[Language.ja]: "操作",
	[Language.ko]: "작업",
	[Language.pt]: "Operações",
	[Language.ru]: "Операции",
	[Language.zh]: "操作",
});

/** The registry's API page. */
export const registry = label({
	[Language.en]: "Registry",
	[Language.de]: "Registry",
	[Language.es]: "Registro",
	[Language.fr]: "Registre",
	[Language.ja]: "レジストリ",
	[Language.ko]: "레지스트리",
	[Language.pt]: "Registro",
	[Language.ru]: "Реестр",
	[Language.zh]: "镜像仓库",
});

/** An operation's path parameters. */
export const pathParameters = label({
	[Language.en]: "Path Parameters",
	[Language.de]: "Pfadparameter",
	[Language.es]: "Parámetros de ruta",
	[Language.fr]: "Paramètres de chemin",
	[Language.ja]: "パスパラメーター",
	[Language.ko]: "경로 매개변수",
	[Language.pt]: "Parâmetros de caminho",
	[Language.ru]: "Параметры пути",
	[Language.zh]: "路径参数",
});

/** An operation's query parameters. */
export const queryParameters = label({
	[Language.en]: "Query Parameters",
	[Language.de]: "Abfrageparameter",
	[Language.es]: "Parámetros de consulta",
	[Language.fr]: "Paramètres de requête",
	[Language.ja]: "クエリパラメーター",
	[Language.ko]: "쿼리 매개변수",
	[Language.pt]: "Parâmetros de consulta",
	[Language.ru]: "Параметры запроса",
	[Language.zh]: "查询参数",
});

/** An operation's body parameters. */
export const bodyParameters = label({
	[Language.en]: "Body Parameters",
	[Language.de]: "Body-Parameter",
	[Language.es]: "Parámetros del cuerpo",
	[Language.fr]: "Paramètres du corps",
	[Language.ja]: "ボディパラメーター",
	[Language.ko]: "본문 매개변수",
	[Language.pt]: "Parâmetros do corpo",
	[Language.ru]: "Параметры тела",
	[Language.zh]: "请求体参数",
});

/** An operation's headers. */
export const headersLabel = label({
	[Language.en]: "Headers",
	[Language.de]: "Header",
	[Language.es]: "Encabezados",
	[Language.fr]: "En-têtes",
	[Language.ja]: "ヘッダー",
	[Language.ko]: "헤더",
	[Language.pt]: "Cabeçalhos",
	[Language.ru]: "Заголовки",
	[Language.zh]: "请求头",
});

/** The values a parameter takes. */
export const oneOf = label({
	[Language.en]: "One of",
	[Language.de]: "Einer von",
	[Language.es]: "Uno de",
	[Language.fr]: "L'un de",
	[Language.ja]: "次のいずれか",
	[Language.ko]: "다음 중 하나",
	[Language.pt]: "Um de",
	[Language.ru]: "Одно из",
	[Language.zh]: "以下之一",
});

/** A nested parameter's properties. */
export const propertiesOf = label({
	[Language.en]: "Properties of",
	[Language.de]: "Eigenschaften von",
	[Language.es]: "Propiedades de",
	[Language.fr]: "Propriétés de",
	[Language.ja]: "プロパティ:",
	[Language.ko]: "속성:",
	[Language.pt]: "Propriedades de",
	[Language.ru]: "Свойства",
	[Language.zh]: "属性：",
});

/** One form of a union of objects, by its number. */
export const formOf = label({
	[Language.en]: "Form {form} of {forms}",
	[Language.de]: "Form {form} von {forms}",
	[Language.es]: "Forma {form} de {forms}",
	[Language.fr]: "Forme {form} sur {forms}",
	[Language.ja]: "形式 {form} / {forms}",
	[Language.ko]: "형식 {form} / {forms}",
	[Language.pt]: "Forma {form} de {forms}",
	[Language.ru]: "Вариант {form} из {forms}",
	[Language.zh]: "形式 {form}/{forms}",
});

/** What `null` means in the type of a response's field. */
export const missingFields = label({
	[Language.en]: "A field that can be `null` can also be missing.",
	[Language.de]: "Ein Feld, das `null` sein kann, kann auch fehlen.",
	[Language.es]: "Un campo que puede ser `null` también puede faltar.",
	[Language.fr]: "Un champ qui peut être `null` peut aussi être absent.",
	[Language.ja]: "`null` になり得るフィールドは、省略されることもあります。",
	[Language.ko]: "`null`일 수 있는 필드는 생략될 수도 있습니다.",
	[Language.pt]: "Um campo que pode ser `null` também pode estar ausente.",
	[Language.ru]: "Поле, которое может быть `null`, может и отсутствовать.",
	[Language.zh]: "可以为 `null` 的字段也可能不存在。",
});

/** Where a threshold's models are explained, by a link to `{href}`. */
export const seeThresholds = label({
	[Language.en]:
		"See the [Thresholds documentation]({href}) for a full overview.",
	[Language.de]:
		"Einen vollständigen Überblick gibt die [Schwellenwerte-Dokumentation]({href}).",
	[Language.es]:
		"Consulte la [documentación de Umbrales]({href}) para una descripción completa.",
	[Language.fr]:
		"Consultez la [documentation des Seuils]({href}) pour une vue d'ensemble complète.",
	[Language.ja]:
		"詳細については、[しきい値のドキュメント]({href})を参照してください。",
	[Language.ko]: "전체 개요는 [임계값 문서]({href})를 참조하세요.",
	[Language.pt]:
		"Consulte a [documentação de Limiares]({href}) para uma visão completa.",
	[Language.ru]: "Полный обзор см. в [документации по Порогам]({href}).",
	[Language.zh]: "完整概述请参阅[阈值文档]({href})。",
});

/** The link to the OpenAPI spec. */
export const viewOpenApi = label({
	[Language.en]: "View OpenAPI Spec",
	[Language.de]: "OpenAPI-Spezifikation ansehen",
	[Language.es]: "Ver la especificación OpenAPI",
	[Language.fr]: "Voir la spécification OpenAPI",
	[Language.ja]: "OpenAPI 仕様を見る",
	[Language.ko]: "OpenAPI 사양 보기",
	[Language.pt]: "Ver especificação OpenAPI",
	[Language.ru]: "Открыть спецификацию OpenAPI",
	[Language.zh]: "查看 OpenAPI 规范",
});

/** The note above each operation, before its link. */
export const apiBeta = label({
	[Language.en]:
		"Breaking Changes: The Bencher API is in beta and under active development. We may introduce breaking changes in future releases. We will announce any breaking changes in the",
	[Language.de]:
		"Breaking Changes: Die Bencher API ist in der Beta-Phase und in aktiver Entwicklung. Künftige Releases können Breaking Changes einführen. Wir kündigen jeden Breaking Change in den",
	[Language.es]:
		"Cambios importantes: la API de Bencher está en beta y en desarrollo activo. Las versiones futuras pueden introducir cambios importantes. Anunciaremos cada cambio importante en las",
	[Language.fr]:
		"Changements majeurs : l'API Bencher est en bêta et en développement actif. Les prochaines versions peuvent introduire des changements majeurs. Nous annoncerons chaque changement majeur dans les",
	[Language.ja]:
		"破壊的変更: Bencher API はベータ版で、活発に開発中です。今後のリリースで破壊的変更が入ることがあります。破壊的変更はすべて次で告知します:",
	[Language.ko]:
		"주요 변경 사항: Bencher API는 베타이며 활발히 개발 중입니다. 향후 릴리스에서 주요 변경 사항이 생길 수 있습니다. 모든 주요 변경 사항은 다음에서 알립니다:",
	[Language.pt]:
		"Mudanças incompatíveis: a API do Bencher está em beta e em desenvolvimento ativo. Versões futuras podem trazer mudanças incompatíveis. Anunciaremos cada mudança incompatível nas",
	[Language.ru]:
		"Критические изменения: API Bencher находится в бета-версии и активно развивается. Будущие релизы могут вносить критические изменения. Мы сообщаем о каждом таком изменении в",
	[Language.zh]:
		"重大变更：Bencher API 处于测试阶段，正在积极开发。未来的版本可能引入重大变更。我们会在以下位置公布每个重大变更：",
});

/** The link to the release notes. */
export const releaseNotes = label({
	[Language.en]: "release notes",
	[Language.de]: "Release Notes an",
	[Language.es]: "notas de la versión",
	[Language.fr]: "notes de version",
	[Language.ja]: "リリースノート",
	[Language.ko]: "릴리스 노트",
	[Language.pt]: "notas de versão",
	[Language.ru]: "примечаниях к выпуску",
	[Language.zh]: "发布说明",
});

/** A header's one value. */
export const setTo = label({
	[Language.en]: "Set to {value}.",
	[Language.de]: "Auf {value} setzen.",
	[Language.es]: "Establézcalo en {value}.",
	[Language.fr]: "Définissez-le sur {value}.",
	[Language.ja]: "{value} を設定します。",
	[Language.ko]: "{value}(으)로 설정합니다.",
	[Language.pt]: "Defina como {value}.",
	[Language.ru]: "Задайте значение {value}.",
	[Language.zh]: "设置为 {value}。",
});

/** The API key's header. */
export const authHeader = label({
	[Language.en]:
		"Set to `Bearer BENCHER_API_KEY`, where `BENCHER_API_KEY` is a valid Bencher API key (or a deprecated API token).",
	[Language.de]:
		"Auf `Bearer BENCHER_API_KEY` setzen, wobei `BENCHER_API_KEY` ein gültiger Bencher API-Schlüssel ist (oder ein veraltetes API-Token).",
	[Language.es]:
		"Establézcalo en `Bearer BENCHER_API_KEY`, donde `BENCHER_API_KEY` es una clave de API de Bencher válida (o un token de API obsoleto).",
	[Language.fr]:
		"Définissez-le sur `Bearer BENCHER_API_KEY`, où `BENCHER_API_KEY` est une clé d'API Bencher valide (ou un jeton d'API obsolète).",
	[Language.ja]:
		"`Bearer BENCHER_API_KEY` を設定します。`BENCHER_API_KEY` は有効な Bencher API キー (または非推奨の API トークン) です。",
	[Language.ko]:
		"`Bearer BENCHER_API_KEY`로 설정합니다. `BENCHER_API_KEY`는 유효한 Bencher API 키 또는 더 이상 사용되지 않는 API 토큰입니다.",
	[Language.pt]:
		"Defina como `Bearer BENCHER_API_KEY`, onde `BENCHER_API_KEY` é uma chave de API do Bencher válida (ou um token de API obsoleto).",
	[Language.ru]:
		"Задайте значение `Bearer BENCHER_API_KEY`, где `BENCHER_API_KEY` это действующий ключ API Bencher (или устаревший токен API).",
	[Language.zh]:
		"设置为 `Bearer BENCHER_API_KEY`，其中 `BENCHER_API_KEY` 是有效的 Bencher API 密钥（或已弃用的 API 令牌）。",
});

/** A public project's operation, which only a private project asks a key for. */
export const privateNeedsKey = label({
	[Language.en]: "Only a private project needs it.",
	[Language.de]: "Nur ein privates Projekt benötigt ihn.",
	[Language.es]: "Solo un proyecto privado lo necesita.",
	[Language.fr]: "Seul un projet privé en a besoin.",
	[Language.ja]: "非公開プロジェクトの場合のみ必要です。",
	[Language.ko]: "비공개 프로젝트에만 필요합니다.",
	[Language.pt]: "Só um projeto privado precisa dele.",
	[Language.ru]: "Нужен только для приватного проекта.",
	[Language.zh]: "只有私有项目需要它。",
});

/** A run, which only a claimed project asks a key for. */
export const claimedNeedsKey = label({
	[Language.en]: "Only a claimed project needs it.",
	[Language.de]: "Nur ein beanspruchtes Projekt benötigt ihn.",
	[Language.es]: "Solo un proyecto reclamado lo necesita.",
	[Language.fr]: "Seul un projet revendiqué en a besoin.",
	[Language.ja]: "取得済みのプロジェクトの場合のみ必要です。",
	[Language.ko]: "클레임된 프로젝트에만 필요합니다.",
	[Language.pt]: "Só um projeto reivindicado precisa dele.",
	[Language.ru]: "Нужен только для заявленного проекта.",
	[Language.zh]: "只有已认领的项目需要它。",
});

/** A folded group's own page, first in the group. */
export const overview = label({
	[Language.en]: "Overview",
	[Language.de]: "Übersicht",
	[Language.es]: "Resumen",
	[Language.fr]: "Vue d'ensemble",
	[Language.ja]: "概要",
	[Language.ko]: "개요",
	[Language.pt]: "Visão geral",
	[Language.ru]: "Обзор",
	[Language.zh]: "概览",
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

/** An operation that no API key can call. */
export const sessionOnly = label({
	[Language.en]:
		"Only a signed in browser session can call this, as the Bencher Console does. An API key and the Bencher CLI get [`session_required`]({href}).",
	[Language.de]:
		"Nur eine angemeldete Browser-Sitzung kann dies aufrufen, wie es die Bencher Console tut. Ein API-Schlüssel und die Bencher CLI erhalten [`session_required`]({href}).",
	[Language.es]:
		"Solo una sesión iniciada en el navegador puede llamar a esta operación, como hace la Bencher Console. Una clave de API y la CLI de Bencher reciben [`session_required`]({href}).",
	[Language.fr]:
		"Seule une session de navigateur connectée peut appeler cette opération, comme le fait la Bencher Console. Une clé d'API et la CLI Bencher reçoivent [`session_required`]({href}).",
	[Language.ja]:
		"この操作を呼び出せるのは、Bencher Console のようにサインイン済みのブラウザセッションだけです。API キーと Bencher CLI には [`session_required`]({href}) が返ります。",
	[Language.ko]:
		"Bencher Console처럼 로그인한 브라우저 세션만 이 작업을 호출할 수 있습니다. API 키와 Bencher CLI는 [`session_required`]({href}) 오류를 받습니다.",
	[Language.pt]:
		"Somente uma sessão de navegador conectada pode chamar esta operação, como faz o Bencher Console. Uma chave de API e a CLI do Bencher recebem [`session_required`]({href}).",
	[Language.ru]:
		"Эту операцию может вызвать только сеанс браузера с выполненным входом, как это делает Bencher Console. Ключ API и Bencher CLI получают [`session_required`]({href}).",
	[Language.zh]:
		"只有已登录的浏览器会话才能调用此操作，Bencher Console 就是这样做的。API 密钥和 Bencher CLI 会收到 [`session_required`]({href})。",
});

/** What an API operation answers. */
export const responseLabel = label({
	[Language.en]: "Response",
	[Language.de]: "Antwort",
	[Language.es]: "Respuesta",
	[Language.fr]: "Réponse",
	[Language.ja]: "レスポンス",
	[Language.ko]: "응답",
	[Language.pt]: "Resposta",
	[Language.ru]: "Ответ",
	[Language.zh]: "响应",
});

/** The errors page's search field. */
export const filterErrors = label({
	[Language.en]: "Filter by code or cause",
	[Language.de]: "Nach Code oder Ursache filtern",
	[Language.es]: "Filtrar por código o causa",
	[Language.fr]: "Filtrer par code ou cause",
	[Language.ja]: "コードまたは原因で絞り込む",
	[Language.ko]: "코드 또는 원인으로 필터링",
	[Language.pt]: "Filtrar por código ou causa",
	[Language.ru]: "Фильтр по коду или причине",
	[Language.zh]: "按代码或原因筛选",
});

/** The errors page, when the search matches no code. */
export const noErrors = label({
	[Language.en]: "No error matches.",
	[Language.de]: "Kein Fehler passt.",
	[Language.es]: "Ningún error coincide.",
	[Language.fr]: "Aucune erreur ne correspond.",
	[Language.ja]: "一致するエラーはありません。",
	[Language.ko]: "일치하는 오류가 없습니다.",
	[Language.pt]: "Nenhum erro corresponde.",
	[Language.ru]: "Подходящих ошибок нет.",
	[Language.zh]: "没有匹配的错误。",
});

/** A kind of error: 400 and the like. */
export const invalidRequests = label({
	[Language.en]: "Invalid Requests",
	[Language.de]: "Ungültige Anfragen",
	[Language.es]: "Solicitudes no válidas",
	[Language.fr]: "Requêtes invalides",
	[Language.ja]: "無効なリクエスト",
	[Language.ko]: "잘못된 요청",
	[Language.pt]: "Solicitações inválidas",
	[Language.ru]: "Неверные запросы",
	[Language.zh]: "无效请求",
});

/** A kind of error: 401 and 403. */
export const accessErrors = label({
	[Language.en]: "Sign In and Permissions",
	[Language.de]: "Anmeldung und Berechtigungen",
	[Language.es]: "Inicio de sesión y permisos",
	[Language.fr]: "Connexion et autorisations",
	[Language.ja]: "サインインと権限",
	[Language.ko]: "로그인 및 권한",
	[Language.pt]: "Login e permissões",
	[Language.ru]: "Вход и права доступа",
	[Language.zh]: "登录与权限",
});

/** A kind of error: 402. */
export const billingErrors = label({
	[Language.en]: "Plan and Billing",
	[Language.de]: "Tarif und Abrechnung",
	[Language.es]: "Plan y facturación",
	[Language.fr]: "Forfait et facturation",
	[Language.ja]: "プランと請求",
	[Language.ko]: "요금제 및 결제",
	[Language.pt]: "Plano e cobrança",
	[Language.ru]: "Тариф и оплата",
	[Language.zh]: "套餐与账单",
});

/** A kind of error: 404 and 410. */
export const notFoundErrors = label({
	[Language.en]: "Not Found",
	[Language.de]: "Nicht gefunden",
	[Language.es]: "No encontrado",
	[Language.fr]: "Introuvable",
	[Language.ja]: "見つからない",
	[Language.ko]: "찾을 수 없음",
	[Language.pt]: "Não encontrado",
	[Language.ru]: "Не найдено",
	[Language.zh]: "未找到",
});

/** A kind of error: 409 and 423. */
export const conflictErrors = label({
	[Language.en]: "Conflicts",
	[Language.de]: "Konflikte",
	[Language.es]: "Conflictos",
	[Language.fr]: "Conflits",
	[Language.ja]: "競合",
	[Language.ko]: "충돌",
	[Language.pt]: "Conflitos",
	[Language.ru]: "Конфликты",
	[Language.zh]: "冲突",
});

/** A kind of error: 429. */
export const limitErrors = label({
	[Language.en]: "Rate Limits",
	[Language.de]: "Ratenbegrenzungen",
	[Language.es]: "Límites de frecuencia",
	[Language.fr]: "Limites de débit",
	[Language.ja]: "レート制限",
	[Language.ko]: "요청 한도",
	[Language.pt]: "Limites de taxa",
	[Language.ru]: "Ограничения частоты",
	[Language.zh]: "速率限制",
});

/** A kind of error: the server's own. */
export const serverErrors = label({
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
