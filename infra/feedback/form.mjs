export const messages = {
	ja: {
		locale: "ja",
		otherLocale: "en",
		otherLabel: "English",
		title: "バグ報告・機能リクエスト",
		intro: "ログインなしで送信できます。送信内容は帳日和の運営者が確認します。",
		kind: "種類",
		bug: "バグ報告",
		feature: "機能リクエスト",
		subject: "件名",
		details: "詳細",
		detailsHint:
			"どの画面で何が起きたか、または何ができると助かるかを教えてください。",
		attachments: "画像・動画（任意）",
		limits:
			"3 個まで、合計 20 MiB。PNG・JPEG は 1 個 5 MiB、MP4・MOV は 1 個 18 MiB まで。",
		privacy:
			"本文と添付ファイルから個人情報や帳簿の内容を隠して送信してください。",
		submit: "送信する",
		success: "送信しました",
		reference: "受付番号",
		back: "新しい報告を送る",
		invalid: "種類、件名、詳細を確かめて、もう一度お試しください。",
		fileType:
			"添付するファイルは PNG、JPEG、MP4、MOV のいずれかを選んでください。",
		tooMany: "添付ファイルは 3 個まで選べます。",
		tooLarge: "添付ファイルが容量の上限を超えています。",
		challenge: "安全確認を完了して、もう一度お試しください。",
		rateLimited: "短時間に送信が続きました。1 分ほど待ってからお試しください。",
		unavailable: "ただいま送信できません。時間をおいてもう一度お試しください。",
		reselect: "添付するファイルがある場合は、もう一度選んでください。",
	},
	en: {
		locale: "en",
		otherLocale: "ja",
		otherLabel: "日本語",
		title: "Bug reports and feature requests",
		intro:
			"You can send feedback without signing in. The Chobiyori team will review your submission.",
		kind: "Type",
		bug: "Bug report",
		feature: "Feature request",
		subject: "Title",
		details: "Details",
		detailsHint:
			"Tell us what happened and on which screen, or describe what you’d like to be able to do.",
		attachments: "Images and videos (optional)",
		limits:
			"Up to 3 files and 20 MiB total. PNG and JPEG files can be up to 5 MiB each, MP4 and MOV up to 18 MiB each.",
		privacy:
			"Hide personal information and bookkeeping details in your message and attachments before sending.",
		submit: "Send feedback",
		success: "Feedback sent",
		reference: "Reference number",
		back: "Send more feedback",
		invalid: "Check the report type, title and details, then try again.",
		fileType: "Choose attachments in PNG, JPEG, MP4 or MOV format.",
		tooMany: "You can attach up to 3 files.",
		tooLarge: "Your attachments exceed the size limit.",
		challenge: "Complete the security check and try again.",
		rateLimited: "Too many submissions in a short time. Try again in a minute.",
		unavailable: "We couldn’t send your feedback. Please try again shortly.",
		reselect: "Select your attachments again before retrying.",
	},
}

const styles = `
	:root { color-scheme: light; color: #263238; background: #f4f6f5; font: 15px/1.55 system-ui, sans-serif }
	* { box-sizing: border-box }
	body { margin: 0 }
	header { background: white; border-bottom: 1px solid #d9e0dd }
	header div, main { max-width: 744px; margin: auto; padding: 0 20px }
	header div { display: flex; align-items: center; justify-content: space-between; min-height: 60px }
	a { color: #235e54 }
	main { margin: 30px auto }
	h1 { margin: 0 0 8px; font-size: clamp(1.35rem, 4vw, 1.75rem); line-height: 1.4 }
	p { margin: 0 }
	.intro { color: #465853; margin-bottom: 18px }
	form, .receipt { display: grid; gap: 16px; border: 1px solid #d9e0dd; border-radius: 12px; background: white; padding: 22px }
	fieldset { border: 0; padding: 0; margin: 0 }
	.choices { display: flex; flex-wrap: wrap; gap: 8px }
	.choices label { display: flex; align-items: center; gap: 7px; padding: 7px 12px; border: 1px solid #bfcac6; border-radius: 7px }
	.choices label:has(:checked) { border-color: #24665c; background: #e7f2ef }
	legend, .field { display: block; margin: 0 0 6px; font-weight: 700 }
	input[type=radio] { accent-color: #24665c; margin: 0 }
	input[type=text], textarea, input[type=file] { width: 100%; min-width: 0; color: inherit; font: inherit }
	input[type=text], textarea { padding: 8px 10px; border: 1px solid #a8b7b1; border-radius: 7px }
	textarea { min-height: 96px; resize: vertical }
	.hint { margin-bottom: 6px; color: #52635d; font-size: 0.9em }
	button { justify-self: start; border: 0; border-radius: 7px; background: #24665c; color: white; padding: 9px 18px; font: inherit; font-weight: 700; cursor: pointer }
	:focus-visible { outline: 2px solid #24665c; outline-offset: 2px }
	.error { padding: 10px 12px; border-radius: 7px; background: #fff2ee; color: #8b291d }
	.receipt code { overflow-wrap: anywhere }
`

function escapeHtml(value = "") {
	return String(value)
		.replaceAll("&", "&amp;")
		.replaceAll("<", "&lt;")
		.replaceAll(">", "&gt;")
		.replaceAll('"', "&quot;")
		.replaceAll("'", "&#39;")
}

export function render(t, { siteKey, fields = {}, error, id }) {
	const action = `/?lang=${t.locale}`
	return `<!doctype html>
<html lang="${t.locale}"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${t.title} | 帳日和</title><style>${styles}</style>
${id ? "" : '<script src="https://challenges.cloudflare.com/turnstile/v0/api.js" async defer></script>'}
</head><body>
<header><div><strong>帳日和</strong><a href="/?lang=${t.otherLocale}" hreflang="${t.otherLocale}">${t.otherLabel}</a></div></header>
<main><h1>${id ? t.success : t.title}</h1>
${
	id
		? `<div class="receipt"><p>${t.reference} <code>${escapeHtml(id)}</code></p><a href="${action}">${t.back}</a></div>`
		: `
<p class="intro">${t.intro}</p>
<form method="post" action="${action}" enctype="multipart/form-data">
${error ? `<div class="error" role="alert"><p>${t[error]}</p><p>${t.reselect}</p></div>` : ""}
<fieldset><legend>${t.kind}</legend><div class="choices">
<label><input type="radio" name="kind" value="bug" ${fields.kind === "feature" ? "" : "checked"}> ${t.bug}</label>
<label><input type="radio" name="kind" value="feature" ${fields.kind === "feature" ? "checked" : ""}> ${t.feature}</label>
</div></fieldset>
<div><label class="field" for="title">${t.subject}</label><input id="title" name="title" type="text" required maxlength="120" value="${escapeHtml(fields.title)}"></div>
<div><label class="field" for="details">${t.details}</label><p class="hint" id="detail-hint">${t.detailsHint}</p>
<textarea id="details" name="details" required maxlength="4000" aria-describedby="detail-hint">${escapeHtml(fields.details)}</textarea></div>
<div><label class="field" for="attachments">${t.attachments}</label><p class="hint" id="limits">${t.limits}</p>
<input id="attachments" name="attachments" type="file" accept=".png,.jpeg,.jpg,.mp4,.mov" multiple aria-describedby="limits privacy"></div>
<p class="hint" id="privacy">${t.privacy}</p>
<div class="cf-turnstile" data-sitekey="${escapeHtml(siteKey)}" data-action="feedback" data-language="${t.locale}" data-size="flexible"></div>
<button type="submit">${t.submit}</button>
</form>`
}
</main></body></html>`
}
