import { Mail } from "lucide-react"
import { useId, useState } from "react"
import { Button } from "@/components/ui/button"
import {
	Card,
	CardContent,
	CardDescription,
	CardHeader,
	CardTitle,
} from "@/components/ui/card"
import { useAppInfo } from "@/features/app-info/app-info"
import { useTranslations } from "@/i18n/use-translations"
import { callCommand, isTauri } from "@/lib/tauri"

const feedbackTemplates = [
	{
		label: "feedbackBug",
		subject: "feedbackBugSubject",
		body: "feedbackBugBody",
	},
	{
		label: "feedbackFeature",
		subject: "feedbackFeatureSubject",
		body: "feedbackFeatureBody",
	},
] as const

function feedbackEmail() {
	const value = import.meta.env.VITE_CHOBIYORI_FEEDBACK_EMAIL?.trim() ?? ""
	return value.length <= 254 &&
		/^[a-z0-9._+-]+@[a-z0-9-]+(\.[a-z0-9-]+)+$/i.test(value)
		? value
		: null
}

function mailto(to: string, subject: string, body: string) {
	return `mailto:${to}?subject=${encodeURIComponent(subject)}&body=${encodeURIComponent(body.replaceAll("\n", "\r\n"))}`
}

export function FeedbackCard() {
	const email = feedbackEmail()
	return email && <FeedbackEmailCard email={email} />
}

function FeedbackEmailCard({ email }: { email: string }) {
	const t = useTranslations("help")
	const descriptionId = useId()
	const [showTemplates, setShowTemplates] = useState(false)
	const [openFailed, setOpenFailed] = useState(false)
	const inDesktop = isTauri() && import.meta.env.MODE !== "mock"
	const { data: appInfo } = useAppInfo()
	const templates = feedbackTemplates.map(({ label, subject, body }) => ({
		key: label,
		label: t(label),
		subject: t(subject),
		body: t(body, { version: appInfo?.version ?? "" }),
	}))

	return (
		<Card>
			<CardHeader>
				<CardTitle>{t("feedbackTitle")}</CardTitle>
				<CardDescription id={descriptionId}>
					{t("feedbackDescription")}
				</CardDescription>
			</CardHeader>
			<CardContent className="flex flex-col gap-3">
				<div className="flex flex-wrap gap-2">
					{templates.map(({ key, label, subject, body }) => (
						<Button key={key} asChild variant="outline">
							<a
								href={mailto(email, subject, body)}
								aria-describedby={descriptionId}
								onClick={async (event) => {
									if (!inDesktop) return
									event.preventDefault()
									setOpenFailed(false)
									try {
										await callCommand("open_feedback_email", { subject, body })
									} catch {
										setOpenFailed(true)
										setShowTemplates(true)
									}
								}}
							>
								<Mail aria-hidden="true" />
								{label}
							</a>
						</Button>
					))}
				</div>
				{openFailed && (
					<p role="alert" className="text-destructive text-sm">
						{t("feedbackOpenFailed")}
					</p>
				)}
				<details
					open={showTemplates}
					onToggle={(event) => setShowTemplates(event.currentTarget.open)}
					className="text-sm"
				>
					<summary className="cursor-pointer text-primary">
						{t("feedbackManual")}
					</summary>
					<p className="mt-2 break-all">{t("feedbackTo", { email })}</p>
					{templates.map(({ key, label, subject, body }) => (
						<div key={key} className="mt-3 rounded-md border p-3">
							<h3 className="font-bold">{label}</h3>
							<p className="mt-1">{t("feedbackSubject", { subject })}</p>
							<pre className="mt-2 whitespace-pre-wrap break-words font-sans">
								{body}
							</pre>
						</div>
					))}
				</details>
			</CardContent>
		</Card>
	)
}
