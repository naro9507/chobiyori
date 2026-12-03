import { Link } from "@tanstack/react-router"
import { MasterCombobox } from "@/features/journal/master-combobox"
import { useJournalMasters } from "@/features/journal/use-master-items"
import { useTranslations } from "@/i18n/use-translations"
import { formatAmount } from "@/lib/amount"
import { type OpenTargets, targetKey } from "./deposits-api"

/**
 * 入金の記録先（請求書・定期売上の月）を選ぶ欄。値は `targetKey` の文字列。空なら結び付けない。
 * 売上をまだ記帳していない請求書は選べない（先に請求書の画面で記帳してもらう）。
 */
export function DepositTargetSelect({
	targets,
	value,
	onChange,
	id,
	...rest
}: {
	targets: OpenTargets | undefined
	value: string
	onChange: (key: string) => void
	id?: string
	"aria-describedby"?: string
	"aria-invalid"?: boolean
	"aria-required"?: boolean
}) {
	const t = useTranslations("deposits")
	const masters = useJournalMasters()
	const invoices = targets?.invoices ?? []
	const months = targets?.planMonths ?? []
	const items = [
		...invoices.map((invoice) => {
			const label = t("invoiceOption", {
				number: invoice.number ?? "",
				name: invoice.recipientName,
				amount: formatAmount(invoice.remaining),
			})
			return {
				id: targetKey({ kind: "invoice", documentId: invoice.documentId }),
				label: invoice.saleRecorded
					? label
					: `${label} ${t("saleNotRecorded")}`,
				disabled: !invoice.saleRecorded,
				group: t("invoices"),
			}
		}),
		...months.map((month) => ({
			id: targetKey({ kind: "plan", planId: month.planId, month: month.month }),
			label: t("planOption", {
				partner: masters.partnerLabel(month.partnerId),
				name: month.name,
				month: month.month,
				amount: formatAmount(month.remaining),
			}),
			group: t("plans"),
		})),
	]
	return (
		<>
			<MasterCombobox
				{...rest}
				id={id}
				items={items}
				value={value || null}
				onChange={(id) => onChange(id ?? "")}
				emptyLabel={t("noTarget")}
				commitOnBlur={false}
			/>
			{invoices
				.filter((i) => !i.saleRecorded)
				.map((i) => (
					<Link
						key={i.documentId}
						className="block text-primary text-sm underline"
						to="/documents"
						search={{ documentId: i.documentId }}
					>
						{t("openUnposted", { number: i.number ?? i.recipientName })}
					</Link>
				))}
		</>
	)
}
