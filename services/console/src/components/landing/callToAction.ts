import { Language } from "../../i18n/ui";

export const title = (lang: Language) => {
	switch (lang) {
		case Language.de:
			return "Ihre nächste Performance-Regression kündigt sich nicht selbst an";
		case Language.en:
			return "Your next performance regression won't announce itself";
		case Language.es:
			return "Tu próxima regresión de rendimiento no se anunciará sola";
		case Language.fr:
			return "Votre prochaine régression de performance ne s'annoncera pas toute seule";
		case Language.ja:
			return "あなたの次のパフォーマンス回帰は自ら知らせてはくれません";
		case Language.ko:
			return "당신의 다음 성능 회귀는 스스로 알리지 않습니다";
		case Language.pt:
			return "Sua próxima regressão de desempenho não vai se anunciar";
		case Language.ru:
			return "Ваша следующая регрессия производительности не объявит о себе";
		case Language.zh:
			return "你的下一次性能回归不会自己提醒你";
	}
};

export const description = (lang: Language) => {
	switch (lang) {
		case Language.en:
			return "Catch it in review, or pay for it in production.";
		case Language.es:
			return "Atrápalo en la revisión, o págalo en producción.";
		case Language.fr:
			return "Attrapez-le en revue, ou payez-le en production.";
		case Language.de:
			return "Entdecken Sie es im Review, oder zahlen Sie dafür in der Produktion.";
		case Language.ja:
			return "レビューで捕まえるか、本番で代償を払うか。";
		case Language.ko:
			return "리뷰에서 잡거나, 프로덕션에서 대가를 치르세요.";
		case Language.pt:
			return "Capture na revisão, ou pague por isso em produção.";
		case Language.ru:
			return "Поймайте на ревью, или заплатите за это в продакшене.";
		case Language.zh:
			return "在代码审查中捕获，或在生产环境中付出代价。";
	}
};

export const primaryCta = (lang: Language) => {
	switch (lang) {
		case Language.de:
			return "Entdecken Sie die nächste Regression";
		case Language.en:
			return "Catch the next regression";
		case Language.es:
			return "Atrapa la próxima regresión";
		case Language.fr:
			return "Attrapez la prochaine régression";
		case Language.ja:
			return "次の回帰を捕まえる";
		case Language.ko:
			return "다음 회귀를 잡으세요";
		case Language.pt:
			return "Capture a próxima regressão";
		case Language.ru:
			return "Поймайте следующую регрессию";
		case Language.zh:
			return "捕获下一次回归";
	}
};
