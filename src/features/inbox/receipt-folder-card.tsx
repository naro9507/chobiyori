import { Button } from "@/components/ui/button"
import { useTranslations } from "@/i18n/use-translations"
import { isAppError } from "@/lib/errors"
import { useErrorMessage } from "@/lib/use-error-message"
import {
	useImportReceiptFolder,
	useReceiptFolder,
	useSetReceiptFolder,
} from "./inbox-api"

export function ReceiptFolderCard() {
	const t = useTranslations("receipts")
	const errorMessage = useErrorMessage()
	const { data: path, error: folderError } = useReceiptFolder()
	const update = useSetReceiptFolder()
	const importFolder = useImportReceiptFolder()
	const busy = update.isPending || importFolder.isPending
	const error = importFolder.error ?? update.error ?? folderError
	const result = importFolder.data

	return (
		<section
			aria-labelledby="receipt-folder-heading"
			className="flex flex-col gap-3 rounded-lg border p-4"
		>
			<div className="flex flex-col gap-1.5 text-sm">
				<h3 id="receipt-folder-heading" className="font-semibold">
					{t("folderImportTitle")}
				</h3>
				<p className="text-muted-foreground">{t("folderImportHint")}</p>
				{path && <p className="wrap-anywhere">{path}</p>}
			</div>
			<div className="flex flex-wrap items-start gap-2">
				{path && (
					<Button
						type="button"
						variant="outline"
						size="sm"
						disabled={busy}
						onClick={() => {
							update.reset()
							importFolder.mutate()
						}}
					>
						{t(importFolder.isPending ? "folderImporting" : "folderImportRun")}
					</Button>
				)}
				<Button
					type="button"
					variant={path ? "ghost" : "outline"}
					size="sm"
					disabled={path === undefined || busy}
					onClick={() =>
						update.mutate("choose", {
							onSuccess: (chosen) => {
								if (chosen !== null && chosen !== path) importFolder.reset()
							},
						})
					}
				>
					{t(path ? "folderImportChange" : "folderImportChoose")}
				</Button>
				{path && (
					<Button
						type="button"
						variant="ghost"
						size="sm"
						disabled={busy}
						onClick={() =>
							update.mutate("clear", { onSuccess: () => importFolder.reset() })
						}
					>
						{t("folderImportClear")}
					</Button>
				)}
			</div>
			{path && result && (
				<div
					role="status"
					className="flex flex-col gap-1 text-muted-foreground text-sm"
				>
					<p>{t("folderImportResult", result)}</p>
					{result.pending > 0 && <p>{t("folderImportRetryHint")}</p>}
				</div>
			)}
			{error && (
				<p role="alert" className="text-destructive text-sm">
					{importFolder.error === error &&
					isAppError(error) &&
					error.code === "fileRead"
						? t("folderImportUnavailable")
						: errorMessage(error)}
				</p>
			)}
		</section>
	)
}
