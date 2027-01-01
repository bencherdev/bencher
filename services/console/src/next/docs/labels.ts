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
	[Language.ru]: "Нужен только для проекта с заявленными правами.",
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

/** The Harnesses tab. */
export const harnessesTab = label({
	[Language.en]: "Harnesses",
	[Language.de]: "Harnesses",
	[Language.es]: "Harnesses",
	[Language.fr]: "Harnesses",
	[Language.ja]: "ハーネス",
	[Language.ko]: "하네스",
	[Language.pt]: "Harnesses",
	[Language.ru]: "Harnesses",
	[Language.zh]: "测试框架",
});

/** The harnesses' index: its sidebar entry, its card, and its title. */
export const benchmarkHarnesses = label({
	[Language.en]: "Benchmark Harnesses",
	[Language.de]: "Benchmark-Harnesses",
	[Language.es]: "Harnesses de benchmarks",
	[Language.fr]: "Harnesses de benchmark",
	[Language.ja]: "ベンチマークハーネス",
	[Language.ko]: "벤치마크 하네스",
	[Language.pt]: "Harnesses de benchmark",
	[Language.ru]: "Benchmark-харнессы",
	[Language.zh]: "基准测试框架",
});

/** A harness page's first section. */
export const installAndRun = label({
	[Language.en]: "Install and Run",
	[Language.de]: "Installieren und ausführen",
	[Language.es]: "Instalar y ejecutar",
	[Language.fr]: "Installer et exécuter",
	[Language.ja]: "インストールと実行",
	[Language.ko]: "설치 및 실행",
	[Language.pt]: "Instalar e executar",
	[Language.ru]: "Установка и запуск",
	[Language.zh]: "安装与运行",
});

/** A harness page's adapter section. */
export const adapterLabel = label({
	[Language.en]: "Adapter",
	[Language.de]: "Adapter",
	[Language.es]: "Adaptador",
	[Language.fr]: "Adaptateur",
	[Language.ja]: "アダプター",
	[Language.ko]: "어댑터",
	[Language.pt]: "Adaptador",
	[Language.ru]: "Адаптер",
	[Language.zh]: "适配器",
});

/** The harness table's first column. */
export const languageOrDomain = label({
	[Language.en]: "Language or Domain",
	[Language.de]: "Sprache oder Bereich",
	[Language.es]: "Lenguaje o dominio",
	[Language.fr]: "Langage ou domaine",
	[Language.ja]: "言語または分野",
	[Language.ko]: "언어 또는 분야",
	[Language.pt]: "Linguagem ou domínio",
	[Language.ru]: "Язык или область",
	[Language.zh]: "语言或领域",
});

/** The harness table's column of names. */
export const harnessLabel = label({
	[Language.en]: "Harness",
	[Language.de]: "Harness",
	[Language.es]: "Harness",
	[Language.fr]: "Harness",
	[Language.ja]: "ハーネス",
	[Language.ko]: "하네스",
	[Language.pt]: "Harness",
	[Language.ru]: "Харнесс",
	[Language.zh]: "基准测试框架",
});

/** The measure and the metric of the threshold to set first. */
export const firstThreshold = label({
	[Language.en]: "First Threshold",
	[Language.de]: "Erster Schwellenwert",
	[Language.es]: "Primer umbral",
	[Language.fr]: "Premier seuil",
	[Language.ja]: "最初のしきい値",
	[Language.ko]: "첫 임계값",
	[Language.pt]: "Primeiro limiar",
	[Language.ru]: "Первый порог",
	[Language.zh]: "首个阈值",
});

/** The harness table's column of the BMF versions an adapter reads results at. */
export const bmfVersion = label({
	[Language.en]: "BMF Version",
	[Language.de]: "BMF Version",
	[Language.es]: "Versión de BMF",
	[Language.fr]: "Version de BMF",
	[Language.ja]: "BMF バージョン",
	[Language.ko]: "BMF 버전",
	[Language.pt]: "Versão do BMF",
	[Language.ru]: "Версия BMF",
	[Language.zh]: "BMF 版本",
});

/** The adapter section's sentence: {name} is the harness, {adapter} its adapter. */
export const adapterReads = label({
	[Language.en]: "The {name} adapter (`{adapter}`) reads {name} output.",
	[Language.de]:
		"Der {name}-Adapter (`{adapter}`) liest die Ausgabe von {name}.",
	[Language.es]:
		"El adaptador de {name} (`{adapter}`) lee la salida de {name}.",
	[Language.fr]: "L'adaptateur {name} (`{adapter}`) lit la sortie de {name}.",
	[Language.ja]:
		"{name} アダプター (`{adapter}`) は {name} の出力を読み取ります。",
	[Language.ko]: "{name} 어댑터(`{adapter}`)는 {name} 출력을 읽습니다.",
	[Language.pt]: "O adaptador do {name} (`{adapter}`) lê a saída do {name}.",
	[Language.ru]: "Адаптер {name} (`{adapter}`) читает вывод {name}.",
	[Language.zh]: "{name} 适配器（`{adapter}`）读取 {name} 的输出。",
});

/** A harness page's measures section. */
export const measuresAndMetrics = label({
	[Language.en]: "Measures and Metrics",
	[Language.de]: "Measures und Metriken",
	[Language.es]: "Medidas y métricas",
	[Language.fr]: "Mesures et métriques",
	[Language.ja]: "メジャーとメトリック",
	[Language.ko]: "측정과 메트릭",
	[Language.pt]: "Medidas e métricas",
	[Language.ru]: "Измерения и метрики",
	[Language.zh]: "度量与指标",
});

/** A table column. */
export const measureCol = label({
	[Language.en]: "Measure",
	[Language.de]: "Measure",
	[Language.es]: "Medida",
	[Language.fr]: "Mesure",
	[Language.ja]: "メジャー",
	[Language.ko]: "측정",
	[Language.pt]: "Medida",
	[Language.ru]: "Измерение",
	[Language.zh]: "度量",
});

/** A table column. */
export const metricsCol = label({
	[Language.en]: "Metrics",
	[Language.de]: "Metriken",
	[Language.es]: "Métricas",
	[Language.fr]: "Métriques",
	[Language.ja]: "メトリック",
	[Language.ko]: "메트릭",
	[Language.pt]: "Métricas",
	[Language.ru]: "Метрики",
	[Language.zh]: "指标",
});

/** A table column. */
export const unitsCol = label({
	[Language.en]: "Units",
	[Language.de]: "Einheiten",
	[Language.es]: "Unidades",
	[Language.fr]: "Unités",
	[Language.ja]: "単位",
	[Language.ko]: "단위",
	[Language.pt]: "Unidades",
	[Language.ru]: "Единицы",
	[Language.zh]: "单位",
});

/** A table column: which way a measure is better. */
export const betterCol = label({
	[Language.en]: "Better",
	[Language.de]: "Besser",
	[Language.es]: "Mejor",
	[Language.fr]: "Meilleur",
	[Language.ja]: "良い方向",
	[Language.ko]: "더 나은 값",
	[Language.pt]: "Melhor",
	[Language.ru]: "Лучше",
	[Language.zh]: "更优",
});

/** A measure that is better lower. */
export const lower = label({
	[Language.en]: "Lower",
	[Language.de]: "Niedriger",
	[Language.es]: "Menor",
	[Language.fr]: "Plus bas",
	[Language.ja]: "低いほど良い",
	[Language.ko]: "낮을수록",
	[Language.pt]: "Menor",
	[Language.ru]: "Ниже",
	[Language.zh]: "越低越好",
});

/** A measure that is better higher. */
export const higher = label({
	[Language.en]: "Higher",
	[Language.de]: "Höher",
	[Language.es]: "Mayor",
	[Language.fr]: "Plus haut",
	[Language.ja]: "高いほど良い",
	[Language.ko]: "높을수록",
	[Language.pt]: "Maior",
	[Language.ru]: "Выше",
	[Language.zh]: "越高越好",
});

/** Before the measure and metric to threshold first: {measure} and {metric}. */
export const thresholdFirst = label({
	[Language.en]: "Threshold the `{measure}` measure's `{metric}` metric first:",
	[Language.de]:
		"Setzen Sie zuerst einen Schwellenwert auf die Metrik `{metric}` der Measure `{measure}`:",
	[Language.es]:
		"Primero, establezca un umbral para la métrica `{metric}` de la medida `{measure}`:",
	[Language.fr]:
		"Définissez d'abord un seuil sur la métrique `{metric}` de la mesure `{measure}` :",
	[Language.ja]:
		"まず、メジャー `{measure}` のメトリック `{metric}` にしきい値を設定します:",
	[Language.ko]:
		"먼저 `{measure}` 측정의 `{metric}` 메트릭에 임계값을 설정합니다:",
	[Language.pt]:
		"Primeiro, defina um limiar para a métrica `{metric}` da medida `{measure}`:",
	[Language.ru]:
		"Сначала задайте порог для метрики `{metric}` измерения `{measure}`:",
	[Language.zh]: "首先为度量 `{measure}` 的指标 `{metric}` 设置阈值：",
});

/** For a harness whose measures the benchmark names itself. */
export const ownMeasures = label({
	[Language.en]:
		"Your benchmark names its own measures and metrics in its Bencher Metric Format JSON.",
	[Language.de]:
		"Ihr Benchmark benennt seine eigenen Measures und Metriken in seinem Bencher Metric Format JSON.",
	[Language.es]:
		"Su benchmark nombra sus propias medidas y métricas en su JSON en Bencher Metric Format.",
	[Language.fr]:
		"Votre benchmark nomme ses propres mesures et métriques dans son JSON au Bencher Metric Format.",
	[Language.ja]:
		"ベンチマークは、Bencher Metric Format の JSON で独自のメジャーとメトリックを指定します。",
	[Language.ko]:
		"벤치마크가 Bencher Metric Format JSON에서 자체 측정과 메트릭의 이름을 지정합니다.",
	[Language.pt]:
		"Seu benchmark nomeia as próprias medidas e métricas no JSON em Bencher Metric Format.",
	[Language.ru]:
		"Ваш бенчмарк сам называет свои измерения и метрики в JSON формата Bencher Metric Format.",
	[Language.zh]:
		"您的基准测试在其 Bencher Metric Format JSON 中命名自己的度量和指标。",
});

/** Before a harness's GitHub Actions workflows. */
export const ciAccessFirst = label({
	[Language.en]:
		"Run [`bencher init`](/docs/reference/cli/init/) in your repository first. It makes the Project and gives the repository CI access, so these workflows need no API key. If your repository cannot have CI access, use [an API key](/docs/guides/github-actions/#api-key).",
	[Language.de]:
		"Führen Sie zuerst [`bencher init`](/docs/reference/cli/init/) in Ihrem Repository aus. Der Befehl erstellt das Projekt und gibt dem Repository CI-Zugriff, sodass diese Workflows keinen API-Schlüssel brauchen. Wenn Ihr Repository keinen CI-Zugriff haben kann, verwenden Sie [einen API-Schlüssel](/docs/guides/github-actions/#api-key).",
	[Language.es]:
		"Ejecute primero [`bencher init`](/docs/reference/cli/init/) en su repositorio. El comando crea el Proyecto y da acceso de CI al repositorio, así que estos workflows no necesitan una clave de API. Si su repositorio no puede tener acceso de CI, use [una clave de API](/docs/guides/github-actions/#api-key).",
	[Language.fr]:
		"Exécutez d'abord [`bencher init`](/docs/reference/cli/init/) dans votre dépôt. La commande crée le Projet et donne l'accès CI au dépôt, ces workflows n'ont donc pas besoin de clé API. Si votre dépôt ne peut pas avoir d'accès CI, utilisez [une clé API](/docs/guides/github-actions/#api-key).",
	[Language.ja]:
		"最初に、リポジトリで [`bencher init`](/docs/reference/cli/init/) を実行します。このコマンドはプロジェクトを作成し、リポジトリに CIアクセスを付与するため、これらのワークフローに API キーは不要です。リポジトリに CIアクセスを付与できない場合は、[API キー](/docs/guides/github-actions/#api-key)を使用します。",
	[Language.ko]:
		"먼저 저장소에서 [`bencher init`](/docs/reference/cli/init/)을 실행합니다. 이 명령은 프로젝트를 만들고 저장소에 CI 액세스를 부여하므로, 이 워크플로에는 API 키가 필요하지 않습니다. 저장소에 CI 액세스를 부여할 수 없다면 [API 키](/docs/guides/github-actions/#api-key)를 사용합니다.",
	[Language.pt]:
		"Primeiro, execute [`bencher init`](/docs/reference/cli/init/) no seu repositório. O comando cria o Projeto e dá acesso de CI ao repositório, então estes workflows não precisam de uma chave de API. Se o seu repositório não puder ter acesso de CI, use [uma chave de API](/docs/guides/github-actions/#api-key).",
	[Language.ru]:
		"Сначала запустите [`bencher init`](/docs/reference/cli/init/) в вашем репозитории. Команда создает Проект и дает репозиторию доступ CI, поэтому этим workflow не нужен ключ API. Если у вашего репозитория не может быть доступа CI, используйте [ключ API](/docs/guides/github-actions/#api-key).",
	[Language.zh]:
		"请先在您的仓库中运行 [`bencher init`](/docs/reference/cli/init/)。它会创建项目，并为仓库授予 CI 访问权限，因此这些工作流不需要 API 密钥。如果您的仓库无法拥有 CI 访问权限，请使用 [API 密钥](/docs/guides/github-actions/#api-key)。",
});

/** Before the GitHub Actions workflows of a harness whose job needs a key. */
export const apiKeyFirst = label({
	[Language.en]:
		"Create a [project API key](/docs/guides/claim/#project-api-key) and add it to your repository as a secret named `BENCHER_API_KEY` before you add these workflows.",
	[Language.de]:
		"Erstellen Sie einen [Projekt-API-Schlüssel](/docs/guides/claim/#project-api-key) und fügen Sie ihn als Secret namens `BENCHER_API_KEY` zu Ihrem Repository hinzu, bevor Sie diese Workflows hinzufügen.",
	[Language.es]:
		"Cree una [clave de API del proyecto](/docs/guides/claim/#project-api-key) y añádala a su repositorio como un secreto llamado `BENCHER_API_KEY` antes de añadir estos workflows.",
	[Language.fr]:
		"Créez une [clé API de projet](/docs/guides/claim/#project-api-key) et ajoutez-la à votre dépôt comme secret nommé `BENCHER_API_KEY` avant d'ajouter ces workflows.",
	[Language.ja]:
		"これらのワークフローを追加する前に、[プロジェクト API キー](/docs/guides/claim/#project-api-key)を作成し、`BENCHER_API_KEY` という名前のシークレットとしてリポジトリに追加します。",
	[Language.ko]:
		"이 워크플로를 추가하기 전에 [프로젝트 API 키](/docs/guides/claim/#project-api-key)를 만들고 `BENCHER_API_KEY`라는 이름의 시크릿으로 저장소에 추가합니다.",
	[Language.pt]:
		"Crie uma [chave de API do projeto](/docs/guides/claim/#project-api-key) e adicione-a ao seu repositório como um secret chamado `BENCHER_API_KEY` antes de adicionar estes workflows.",
	[Language.ru]:
		"Создайте [ключ API проекта](/docs/guides/claim/#project-api-key) и добавьте его в репозиторий как секрет с именем `BENCHER_API_KEY`, прежде чем добавлять эти workflow.",
	[Language.zh]:
		"在添加这些工作流之前，请创建一个 [项目 API 密钥](/docs/guides/claim/#project-api-key)，并将其作为名为 `BENCHER_API_KEY` 的 secret 添加到您的仓库。",
});

/** After it, on Build Time. */
export const buildTimeKey = label({
	[Language.en]:
		"This job keeps an API key, because `--build-time` runs your build in the job that sends the result.",
	[Language.de]:
		"Dieser Job behält einen API-Schlüssel, weil `--build-time` Ihren Build in dem Job ausführt, der das Ergebnis sendet.",
	[Language.es]:
		"Este job conserva una clave de API, porque `--build-time` ejecuta su build en el job que envía el resultado.",
	[Language.fr]:
		"Ce job garde une clé API, car `--build-time` exécute votre build dans le job qui envoie le résultat.",
	[Language.ja]:
		"`--build-time` は結果を送信するジョブの中でビルドを実行するため、このジョブでは引き続き API キーを使用します。",
	[Language.ko]:
		"`--build-time`은 결과를 전송하는 작업에서 빌드를 실행하므로, 이 작업은 API 키를 계속 사용합니다.",
	[Language.pt]:
		"Este job mantém uma chave de API, porque `--build-time` executa o seu build no job que envia o resultado.",
	[Language.ru]:
		"Это задание сохраняет ключ API, потому что `--build-time` запускает вашу сборку в том же задании, которое отправляет результат.",
	[Language.zh]:
		"此作业仍然使用 API 密钥，因为 `--build-time` 会在发送结果的作业中运行您的构建。",
});

/** Before a harness's GitHub Actions workflows, after what its repository needs. */
export const actionsGuide = label({
	[Language.en]:
		"See [the GitHub Actions guide](/docs/guides/github-actions/) for a full overview.",
	[Language.de]:
		"Eine vollständige Übersicht finden Sie im [GitHub Actions-Leitfaden](/docs/guides/github-actions/).",
	[Language.es]:
		"Consulte [la guía de GitHub Actions](/docs/guides/github-actions/) para una descripción completa.",
	[Language.fr]:
		"Consultez [le guide GitHub Actions](/docs/guides/github-actions/) pour une vue d'ensemble complète.",
	[Language.ja]:
		"詳しくは[GitHub Actions ガイド](/docs/guides/github-actions/)をご覧ください。",
	[Language.ko]:
		"전체 개요는 [GitHub Actions 가이드](/docs/guides/github-actions/)를 참조하세요.",
	[Language.pt]:
		"Veja [o guia do GitHub Actions](/docs/guides/github-actions/) para uma visão completa.",
	[Language.ru]:
		"Полный обзор см. в [руководстве по GitHub Actions](/docs/guides/github-actions/).",
	[Language.zh]:
		"完整概述请参阅 [GitHub Actions 指南](/docs/guides/github-actions/)。",
});

/** Above a harness's workflow for the base branch, as the GitHub Actions guide says it. */
export const baseBranch = label({
	[Language.en]: "Base Branch",
	[Language.de]: "Basis-Branch",
	[Language.es]: "Rama Base",
	[Language.fr]: "Branche de Base",
	[Language.ja]: "ベースブランチ",
	[Language.ko]: "기본 브랜치",
	[Language.pt]: "Branch Base",
	[Language.ru]: "Основная ветка",
	[Language.zh]: "基础分支",
});

/** Above a harness's workflow for pull requests. */
export const pullRequests = label({
	[Language.en]: "Pull Requests",
	[Language.de]: "Pull Requests",
	[Language.es]: "Pull Requests",
	[Language.fr]: "Pull Requests",
	[Language.ja]: "プルリクエスト",
	[Language.ko]: "Pull Requests",
	[Language.pt]: "Pull Requests",
	[Language.ru]: "Pull Requests",
	[Language.zh]: "Pull Requests",
});

/** Above a harness's workflow that archives the branch of a closed pull request. */
export const closedPullRequests = label({
	[Language.en]: "Closed Pull Requests",
	[Language.de]: "Geschlossene Pull Requests",
	[Language.es]: "Pull Requests Cerrados",
	[Language.fr]: "Pull Requests Fermées",
	[Language.ja]: "クローズされたプルリクエスト",
	[Language.ko]: "닫힌 Pull Requests",
	[Language.pt]: "Pull Requests Fechados",
	[Language.ru]: "Закрытые Pull Requests",
	[Language.zh]: "已关闭的 Pull Requests",
});

/** A harness page's plot section. */
export const perfPlot = label({
	[Language.en]: "Perf Plot",
	[Language.de]: "Perf-Plot",
	[Language.es]: "Gráfico de rendimiento",
	[Language.fr]: "Graphique de performance",
	[Language.ja]: "パフォーマンスプロット",
	[Language.ko]: "성능 플롯",
	[Language.pt]: "Gráfico de desempenho",
	[Language.ru]: "График производительности",
	[Language.zh]: "性能图",
});

/** A harness page's learn section, before the post's title. */
export const learnMore = label({
	[Language.en]: "Read",
	[Language.de]: "Lesen Sie",
	[Language.es]: "Lea",
	[Language.fr]: "Lisez",
	[Language.ja]: "読む:",
	[Language.ko]: "읽기:",
	[Language.pt]: "Leia",
	[Language.ru]: "Читайте",
	[Language.zh]: "阅读",
});

/** A harness page's closer: {name} is the harness. */
export const congratsHarness = label({
	[Language.en]:
		"Congrats! You have learned how to track {name} benchmarks in CI! 🎉",
	[Language.de]:
		"Herzlichen Glückwunsch! Sie haben gelernt, wie Sie {name}-Benchmarks in CI verfolgen! 🎉",
	[Language.es]:
		"¡Felicidades! ¡Ha aprendido a hacer seguimiento de los benchmarks de {name} en CI! 🎉",
	[Language.fr]:
		"Félicitations ! Vous avez appris à suivre les benchmarks {name} en CI ! 🎉",
	[Language.ja]:
		"おめでとうございます！CI で {name} のベンチマークを追跡する方法を学びました！🎉",
	[Language.ko]:
		"축하합니다! CI에서 {name} 벤치마크를 추적하는 방법을 배웠습니다! 🎉",
	[Language.pt]:
		"Parabéns! Você aprendeu a acompanhar os benchmarks do {name} no CI! 🎉",
	[Language.ru]:
		"Поздравляем! Вы узнали, как отслеживать бенчмарки {name} в CI! 🎉",
	[Language.zh]: "恭喜！您已经学会了如何在 CI 中跟踪 {name} 基准测试！🎉",
});

/** The Keep Going card's label. */
export const keepGoing = label({
	[Language.en]: "Keep Going",
	[Language.de]: "Weiter",
	[Language.es]: "Continúa",
	[Language.fr]: "Continuez",
	[Language.ja]: "続ける",
	[Language.ko]: "계속하기",
	[Language.pt]: "Continue",
	[Language.ru]: "Продолжайте",
	[Language.zh]: "继续",
});

/** A learn post's call to action: {name} is the post's harness. */
export const ctaHarness = label({
	[Language.en]: "Track your {name} benchmarks in CI",
	[Language.de]: "Verfolgen Sie Ihre {name}-Benchmarks in CI",
	[Language.es]: "Haga seguimiento de sus benchmarks de {name} en CI",
	[Language.fr]: "Suivez vos benchmarks {name} en CI",
	[Language.ja]: "{name} のベンチマークを CI で追跡する",
	[Language.ko]: "CI에서 {name} 벤치마크 추적하기",
	[Language.pt]: "Acompanhe seus benchmarks do {name} no CI",
	[Language.ru]: "Отслеживайте бенчмарки {name} в CI",
	[Language.zh]: "在 CI 中跟踪您的 {name} 基准测试",
});

/** A learn post's call to action, for a post with no harness. */
export const ctaDefault = label({
	[Language.en]: "Catch performance regressions before they merge",
	[Language.de]:
		"Erkennen Sie Performance-Regressionen, bevor sie gemergt werden",
	[Language.es]: "Detecte regresiones de rendimiento antes de que se fusionen",
	[Language.fr]: "Détectez les régressions de performance avant leur fusion",
	[Language.ja]: "パフォーマンスのリグレッションをマージ前に検出する",
	[Language.ko]: "병합되기 전에 성능 회귀를 잡아내세요",
	[Language.pt]: "Detecte regressões de desempenho antes que sejam mescladas",
	[Language.ru]: "Ловите регрессии производительности до слияния",
	[Language.zh]: "在合并之前发现性能回归",
});

/** The call to action's sign-up button. */
export const startForFree = label({
	[Language.en]: "Start for free",
	[Language.de]: "Kostenlos starten",
	[Language.es]: "Comience gratis",
	[Language.fr]: "Commencer gratuitement",
	[Language.ja]: "無料で始める",
	[Language.ko]: "무료로 시작하기",
	[Language.pt]: "Comece grátis",
	[Language.ru]: "Начать бесплатно",
	[Language.zh]: "免费开始",
});

/** The call to action's link to the harness's page: {name} is the harness. */
export const harnessDocs = label({
	[Language.en]: "{name} docs",
	[Language.de]: "{name}-Dokumentation",
	[Language.es]: "Documentación de {name}",
	[Language.fr]: "Documentation {name}",
	[Language.ja]: "{name} のドキュメント",
	[Language.ko]: "{name} 문서",
	[Language.pt]: "Documentação do {name}",
	[Language.ru]: "Документация {name}",
	[Language.zh]: "{name} 文档",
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

export const reportAProblem = label({
	[Language.en]: "Report a problem",
	[Language.de]: "Problem melden",
	[Language.es]: "Informar de un problema",
	[Language.fr]: "Signaler un problème",
	[Language.ja]: "問題を報告",
	[Language.ko]: "문제 신고",
	[Language.pt]: "Relatar um problema",
	[Language.ru]: "Сообщить о проблеме",
	[Language.zh]: "报告问题",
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

/** A harness page's part on how its adapter reads the output. */
export const howItReads = label({
	[Language.en]: "How it reads",
	[Language.de]: "So wird die Ausgabe gelesen",
	[Language.es]: "Cómo se lee la salida",
	[Language.fr]: "Comment la sortie est lue",
	[Language.ja]: "出力の読み取り方",
	[Language.ko]: "출력을 읽는 방식",
	[Language.pt]: "Como a saída é lida",
	[Language.ru]: "Как читается вывод",
	[Language.zh]: "输出的读取方式",
});

/** What the boundary means, and the machine it suits. */
export const sharedNote = label({
	[Language.en]:
		"The `0.20` boundary alerts at 20% worse than the newest result before it, so your next run on the same branch is compared with this one. It suits a shared CI runner and your own computer. On [Bare Metal](/docs/start/bare-metal/), use `0.05`.",
	[Language.de]:
		"Die Grenze `0.20` löst einen Alarm aus, wenn ein Ergebnis 20 % schlechter ist als das neueste davor. Ihr nächster Lauf auf demselben Branch wird also mit diesem verglichen. Das passt zu einem geteilten CI-Runner und zu Ihrem eigenen Computer. Verwenden Sie auf [Bare Metal](/docs/start/bare-metal/) `0.05`.",
	[Language.es]:
		"El límite `0.20` genera una alerta cuando un resultado es un 20 % peor que el más reciente antes de él, así que su próxima ejecución en la misma rama se compara con esta. Conviene a un runner de CI compartido y a su propio ordenador. En [Bare Metal](/docs/start/bare-metal/), use `0.05`.",
	[Language.fr]:
		"La limite `0.20` déclenche une alerte quand un résultat est 20 % moins bon que le plus récent avant lui : votre prochaine exécution sur la même branche est donc comparée à celle-ci. Elle convient à un runner de CI partagé et à votre propre ordinateur. Sur [Bare Metal](/docs/start/bare-metal/), utilisez `0.05`.",
	[Language.ja]:
		"境界 `0.20` は、結果がその直前の最新の結果より 20% 悪化するとアラートを生成します。つまり、同じブランチでの次の実行は今回の実行と比較されます。これは共有の CI ランナーとご自分のコンピューターに適しています。[ベアメタル](/docs/start/bare-metal/)では `0.05` を使用してください。",
	[Language.ko]:
		"경계 `0.20`는 결과가 바로 앞의 최신 결과보다 20% 나빠지면 경고를 생성합니다. 그래서 같은 브랜치의 다음 실행은 이번 실행과 비교됩니다. 이 값은 공유 CI 러너와 사용자의 컴퓨터에 적합합니다. [베어 메탈](/docs/start/bare-metal/)에서는 `0.05`를 사용하세요.",
	[Language.pt]:
		"O limite `0.20` gera um alerta quando um resultado é 20% pior que o mais recente antes dele, então a sua próxima execução no mesmo branch é comparada com esta. Ele serve para um runner de CI compartilhado e para o seu próprio computador. Em [Bare Metal](/docs/start/bare-metal/), use `0.05`.",
	[Language.ru]:
		"Граница `0.20` создает оповещение, когда результат на 20 % хуже самого нового результата перед ним, поэтому следующий запуск в той же ветке сравнивается с этим. Она подходит для общего CI-раннера и для вашего собственного компьютера. На [Bare Metal](/docs/start/bare-metal/) используйте `0.05`.",
	[Language.zh]:
		"边界 `0.20` 会在结果比它之前最新的结果差 20% 时生成警报，因此您在同一分支上的下一次运行会与这一次比较。它适合共享的 CI Runner 和您自己的电脑。在[裸机](/docs/start/bare-metal/)上，请使用 `0.05`。",
});

/** What the boundary of a metric that is the same on every machine means. */
export const exactNote = label({
	[Language.en]:
		"The `0.05` boundary alerts at 5% worse than the newest result before it, so your next run on the same branch is compared with this one. This metric does not depend on the machine, so `0.05` suits every runner.",
	[Language.de]:
		"Die Grenze `0.05` löst einen Alarm aus, wenn ein Ergebnis 5 % schlechter ist als das neueste davor. Ihr nächster Lauf auf demselben Branch wird also mit diesem verglichen. Diese Metrik hängt nicht von der Maschine ab, daher passt `0.05` zu jedem Runner.",
	[Language.es]:
		"El límite `0.05` genera una alerta cuando un resultado es un 5 % peor que el más reciente antes de él, así que su próxima ejecución en la misma rama se compara con esta. Esta métrica no depende de la máquina, así que `0.05` sirve para cualquier runner.",
	[Language.fr]:
		"La limite `0.05` déclenche une alerte quand un résultat est 5 % moins bon que le plus récent avant lui : votre prochaine exécution sur la même branche est donc comparée à celle-ci. Cette métrique ne dépend pas de la machine : `0.05` convient donc à tous les runners.",
	[Language.ja]:
		"境界 `0.05` は、結果がその直前の最新の結果より 5% 悪化するとアラートを生成します。つまり、同じブランチでの次の実行は今回の実行と比較されます。このメトリックはマシンに依存しないため、`0.05` はどのランナーにも適しています。",
	[Language.ko]:
		"경계 `0.05`는 결과가 바로 앞의 최신 결과보다 5% 나빠지면 경고를 생성합니다. 그래서 같은 브랜치의 다음 실행은 이번 실행과 비교됩니다. 이 메트릭은 머신에 따라 달라지지 않으므로 `0.05`는 모든 러너에 적합합니다.",
	[Language.pt]:
		"O limite `0.05` gera um alerta quando um resultado é 5% pior que o mais recente antes dele, então a sua próxima execução no mesmo branch é comparada com esta. Esta métrica não depende da máquina, então `0.05` serve para qualquer runner.",
	[Language.ru]:
		"Граница `0.05` создает оповещение, когда результат на 5 % хуже самого нового результата перед ним, поэтому следующий запуск в той же ветке сравнивается с этим. Эта метрика не зависит от машины, поэтому `0.05` подходит для любого раннера.",
	[Language.zh]:
		"边界 `0.05` 会在结果比它之前最新的结果差 5% 时生成警报，因此您在同一分支上的下一次运行会与这一次比较。该指标不取决于机器，因此 `0.05` 适合任何 Runner。",
});

/** The same, where the first metric is a tail percentile: {metric} is it. */
export const tailNote = label({
	[Language.en]:
		"A tail metric such as `{metric}` can vary more: widen the boundary if yours does.",
	[Language.de]:
		"Eine Tail-Metrik wie `{metric}` kann stärker schwanken: Erweitern Sie die Grenze, wenn das bei Ihnen so ist.",
	[Language.es]:
		"Una métrica de cola como `{metric}` puede variar más: amplíe el límite si la suya lo hace.",
	[Language.fr]:
		"Une métrique de queue comme `{metric}` peut varier davantage : élargissez la limite si c'est le cas de la vôtre.",
	[Language.ja]:
		"`{metric}` のようなテールメトリックは変動が大きいことがあります。その場合は境界を広げてください。",
	[Language.ko]:
		"`{metric}` 같은 꼬리 메트릭은 변동이 더 클 수 있습니다. 그런 경우에는 경계를 넓히세요.",
	[Language.pt]:
		"Uma métrica de cauda como `{metric}` pode variar mais: amplie o limite se a sua variar.",
	[Language.ru]:
		"Хвостовая метрика, такая как `{metric}`, может колебаться сильнее: расширьте границу, если это ваш случай.",
	[Language.zh]:
		"`{metric}` 这样的尾部指标波动可能更大：如果您的指标如此，请放宽边界。",
});

export const copyMarkdown = label({
	[Language.en]: "Copy as Markdown",
	[Language.de]: "Als Markdown kopieren",
	[Language.es]: "Copiar como Markdown",
	[Language.fr]: "Copier en Markdown",
	[Language.ja]: "Markdown としてコピー",
	[Language.ko]: "Markdown으로 복사",
	[Language.pt]: "Copiar como Markdown",
	[Language.ru]: "Копировать как Markdown",
	[Language.zh]: "复制为 Markdown",
});

export const viewMarkdown = label({
	[Language.en]: "View as Markdown",
	[Language.de]: "Als Markdown anzeigen",
	[Language.es]: "Ver como Markdown",
	[Language.fr]: "Afficher en Markdown",
	[Language.ja]: "Markdown で表示",
	[Language.ko]: "Markdown으로 보기",
	[Language.pt]: "Ver como Markdown",
	[Language.ru]: "Открыть как Markdown",
	[Language.zh]: "以 Markdown 查看",
});

/** `{tool}` is the tool's name, the same in every locale. */
export const openIn = label({
	[Language.en]: "Open in {tool}",
	[Language.de]: "In {tool} öffnen",
	[Language.es]: "Abrir en {tool}",
	[Language.fr]: "Ouvrir dans {tool}",
	[Language.ja]: "{tool} で開く",
	[Language.ko]: "{tool}에서 열기",
	[Language.pt]: "Abrir no {tool}",
	[Language.ru]: "Открыть в {tool}",
	[Language.zh]: "在 {tool} 中打开",
});

export const pageActions = label({
	[Language.en]: "Page actions",
	[Language.de]: "Seitenaktionen",
	[Language.es]: "Acciones de la página",
	[Language.fr]: "Actions de la page",
	[Language.ja]: "ページ操作",
	[Language.ko]: "페이지 작업",
	[Language.pt]: "Ações da página",
	[Language.ru]: "Действия со страницей",
	[Language.zh]: "页面操作",
});

export const morePageActions = label({
	[Language.en]: "More page actions",
	[Language.de]: "Weitere Seitenaktionen",
	[Language.es]: "Más acciones de la página",
	[Language.fr]: "Autres actions de la page",
	[Language.ja]: "その他のページ操作",
	[Language.ko]: "페이지 작업 더 보기",
	[Language.pt]: "Mais ações da página",
	[Language.ru]: "Другие действия со страницей",
	[Language.zh]: "更多页面操作",
});

/** A page's prompt for a chat: `{url}` is its Markdown twin's address, which the browser fills in. */
export const askSentence = label({
	[Language.en]: "Read {url} so I can ask questions about it.",
	[Language.de]: "Lies {url}, damit ich dir Fragen dazu stellen kann.",
	[Language.es]: "Lee {url} para que pueda hacerte preguntas sobre ella.",
	[Language.fr]:
		"Lis {url} pour que je puisse te poser des questions à son sujet.",
	[Language.ja]: "{url} を読んでください。内容について質問します。",
	[Language.ko]: "{url}을(를) 읽어 주세요. 그 내용에 대해 질문하겠습니다.",
	[Language.pt]: "Leia {url} para que eu possa fazer perguntas sobre ela.",
	[Language.ru]: "Прочитай {url}, чтобы я мог задать вопросы по ней.",
	[Language.zh]: "阅读 {url}，以便我就其内容提问。",
});
