import { ExternalLink } from "lucide-react"
import { useId, useState } from "react"
import { Button } from "@/components/ui/button"
import {
	Card,
	CardContent,
	CardDescription,
	CardHeader,
	CardTitle,
} from "@/components/ui/card"
import { useTranslations } from "@/i18n/use-translations"
import { callCommand, isTauri } from "@/lib/tauri"

function feedbackFormUrl() {
	const value = import.meta.env.VITE_CHOBIYORI_FEEDBACK_FORM_URL
	if (!value) return null
	try {
		const url = new URL(value.trim())
		return url.protocol === "https:" && !url.username && !url.password
			? url.href
			: null
	} catch {
		return null
	}
}

export function FeedbackCard() {
	const t = useTranslations("help")
	const descriptionId = useId()
	const [openFailed, setOpenFailed] = useState(false)
	const inDesktop = isTauri() && import.meta.env.MODE !== "mock"
	const url = feedbackFormUrl()
	if (!url) return null

	return (
		<Card>
			<CardHeader>
				<CardTitle>{t("feedbackTitle")}</CardTitle>
				<CardDescription id={descriptionId}>
					{t("feedbackDescription")}
				</CardDescription>
			</CardHeader>
			<CardContent className="flex flex-col gap-2">
				<Button asChild variant="outline" className="self-start">
					<a
						href={url}
						target="_blank"
						rel="noreferrer"
						aria-describedby={descriptionId}
						onClick={async (event) => {
							if (!inDesktop) return
							event.preventDefault()
							setOpenFailed(false)
							try {
								await callCommand("open_feedback_form")
							} catch {
								setOpenFailed(true)
							}
						}}
					>
						{t("feedbackOpen")}
						<ExternalLink aria-hidden="true" />
					</a>
				</Button>
				{openFailed && (
					<p role="alert" className="text-destructive text-sm">
						{t("feedbackOpenFailed")}
					</p>
				)}
			</CardContent>
		</Card>
	)
}
