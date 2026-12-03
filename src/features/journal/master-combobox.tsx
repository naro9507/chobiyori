import { ChevronDown } from "lucide-react"
import {
	type ComponentProps,
	type CSSProperties,
	Fragment,
	type KeyboardEvent,
	useCallback,
	useEffect,
	useId,
	useRef,
	useState,
} from "react"
import { Input } from "@/components/ui/input"
import { useTranslations } from "@/i18n/use-translations"
import { cn } from "@/lib/utils"

/** 検索には表示名のほか、コード・かな・別名も使える。 */
export type ComboboxItem<Id = number> = {
	id: Id
	label: string
	code?: string
	search?: string
	group?: string
	disabled?: boolean
}

function normalize(text: string) {
	return text
		.normalize("NFKC")
		.toLowerCase()
		.replace(/[ァ-ヶ]/g, (kana) =>
			String.fromCharCode(kana.charCodeAt(0) - 0x60)
		)
		.trim()
}

function display(item: ComboboxItem<unknown> | undefined) {
	return item?.code ? `${item.code} ${item.label}` : (item?.label ?? "")
}

function filterItems<T extends ComboboxItem<unknown>>(
	items: T[],
	needle: string
) {
	if (!needle) return items
	const byCode: T[] = []
	const byName: T[] = []
	for (const item of items) {
		const code = normalize(item.code ?? "")
		if (code === needle) {
			byCode.unshift(item)
		} else if (code.startsWith(needle)) {
			byCode.push(item)
		} else if (
			normalize(`${display(item)} ${item.search ?? ""}`).includes(needle)
		) {
			byName.push(item)
		}
	}
	return [...byCode, ...byName]
}

/** クリックで候補を開き、文字を入れると絞り込む。テンキーでの連続入力にも使う。 */
export function MasterCombobox<Id extends number | string>({
	items,
	value,
	onChange,
	emptyLabel,
	commitOnBlur = true,
	className,
	...inputProps
}: {
	items: ComboboxItem<Id>[]
	value: Id | null
	onChange: (id: Id | null) => void
	emptyLabel?: string
	commitOnBlur?: boolean
} & Omit<ComponentProps<"input">, "value" | "onChange">) {
	const t = useTranslations("journal")
	const listId = useId()
	const [query, setQuery] = useState<string | null>(null)
	const [position, setPosition] = useState<CSSProperties | null>(null)
	const [active, setActive] = useState(0)
	const inputRef = useRef<HTMLInputElement>(null)
	const listRef = useRef<HTMLDivElement>(null)
	const open = position !== null
	const allItems: ComboboxItem<Id | null>[] = emptyLabel
		? [{ id: null, label: emptyLabel }, ...items]
		: items
	const text = display(items.find((item) => item.id === value))
	const needle = normalize(query ?? "")
	const options = open ? filterItems(allItems, needle) : []
	const activeOption = options[active]

	const updatePosition = useCallback(() => {
		const rect = inputRef.current?.getBoundingClientRect()
		if (!rect) return
		const gap = 4
		const below = window.innerHeight - rect.bottom
		const above = rect.top
		const showAbove = below < 288 && above > below
		const width = Math.max(rect.width, 224)
		const left = Math.max(
			gap,
			Math.min(rect.left, window.innerWidth - width - gap)
		)
		setPosition({
			left,
			minWidth: Math.min(width, window.innerWidth - gap * 2),
			maxWidth: Math.min(Math.max(width, 384), window.innerWidth - left - gap),
			maxHeight: Math.min(288, (showAbove ? above : below) - gap * 2),
			...(showAbove
				? { bottom: window.innerHeight - rect.top + gap }
				: { top: rect.bottom + gap }),
		})
	}, [])

	function openList() {
		updatePosition()
		const selected = allItems.findIndex((item) => item.id === value)
		setActive(
			selected < 0 ? allItems.findIndex((item) => !item.disabled) : selected
		)
	}

	function closeList() {
		setPosition(null)
		setQuery(null)
	}

	// 表や画面をスクロールしても候補を入力欄の位置に合わせる。
	useEffect(() => {
		if (!open) return
		const reposition = (event: Event) => {
			if (event.target !== listRef.current) updatePosition()
		}
		window.addEventListener("scroll", reposition, true)
		window.addEventListener("resize", reposition)
		return () => {
			window.removeEventListener("scroll", reposition, true)
			window.removeEventListener("resize", reposition)
		}
	}, [open, updatePosition])

	useEffect(() => {
		if (!open) return
		const list = listRef.current
		const option = document.getElementById(`${listId}-${active}`)
		if (!list || !option) return
		const itemRect = option.getBoundingClientRect()
		const listRect = list.getBoundingClientRect()
		if (itemRect.bottom > listRect.bottom)
			list.scrollTop += itemRect.bottom - listRect.bottom
		else if (itemRect.top < listRect.top)
			list.scrollTop -= listRect.top - itemRect.top
	}, [active, listId, open])

	function choose(id: Id | null) {
		closeList()
		if (id !== value) onChange(id)
	}

	/** 未確定の検索でフォーカスが外れたら、選択済みの値を表示する。 */
	function blur() {
		if (commitOnBlur && query !== null) {
			if (!needle) {
				choose(null)
				return
			}
			if (activeOption && !activeOption.disabled) {
				choose(activeOption.id)
				return
			}
		}
		closeList()
	}

	function onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
		// 日本語入力の変換中の Enter・矢印は、変換のために使う。
		if (event.nativeEvent.isComposing || event.keyCode === 229) return
		if (event.key === "ArrowDown" || event.key === "ArrowUp") {
			event.preventDefault()
			if (!open) {
				openList()
				return
			}
			const step = event.key === "ArrowDown" ? 1 : -1
			for (let index = active + step; options[index]; index += step) {
				if (!options[index].disabled) {
					setActive(index)
					break
				}
			}
		} else if (event.key === "Enter" && open) {
			event.preventDefault()
			if (activeOption && !activeOption.disabled) choose(activeOption.id)
			else if (commitOnBlur && query !== null && !needle) choose(null)
			else event.stopPropagation()
		} else if (event.key === "Escape" && open) {
			event.preventDefault()
			event.stopPropagation()
			closeList()
		}
	}

	return (
		<div>
			<div className="relative">
				<Input
					{...inputProps}
					ref={inputRef}
					className={cn(className, "pr-8")}
					role="combobox"
					autoComplete="off"
					aria-autocomplete="list"
					aria-expanded={open}
					aria-controls={open ? listId : undefined}
					aria-activedescendant={
						activeOption && !activeOption.disabled
							? `${listId}-${active}`
							: undefined
					}
					placeholder={
						inputProps.placeholder ?? emptyLabel ?? t("searchChoices")
					}
					value={query ?? text}
					onChange={(e) => {
						const next = e.target.value
						setQuery(next)
						if (!open) updatePosition()
						if (listRef.current) listRef.current.scrollTop = 0
						const normalized = normalize(next)
						setActive(
							!normalized && commitOnBlur && !emptyLabel
								? -1
								: filterItems(allItems, normalized).findIndex(
										(item) => !item.disabled
									)
						)
					}}
					onFocus={(e) => e.currentTarget.select()}
					onClick={(e) => {
						if (open) return
						openList()
						e.currentTarget.select()
					}}
					onBlur={blur}
					onKeyDown={onKeyDown}
				/>
				<button
					type="button"
					tabIndex={-1}
					disabled={inputProps.disabled}
					aria-label={t("toggleChoices")}
					aria-expanded={open}
					aria-controls={open ? listId : undefined}
					className="absolute inset-y-0 right-0 flex w-8 items-center justify-center text-muted-foreground disabled:opacity-50"
					onMouseDown={(e) => e.preventDefault()}
					onClick={() => {
						if (open) closeList()
						else {
							inputRef.current?.focus()
							openList()
						}
					}}
				>
					<ChevronDown className="size-4" aria-hidden="true" />
				</button>
			</div>
			{position && (
				<div
					ref={listRef}
					id={listId}
					role="listbox"
					aria-label={t("choices")}
					style={position}
					className="fixed z-50 w-max overflow-y-auto overscroll-contain rounded-md border bg-popover py-1 text-popover-foreground text-sm shadow-sm"
				>
					{options.length === 0 && (
						<p role="status" className="px-3 py-1.5 text-muted-foreground">
							{t("noCandidates")}
						</p>
					)}
					{options.map((item, index) => (
						<Fragment key={item.id ?? ""}>
							{item.group && item.group !== options[index - 1]?.group && (
								<div
									role="presentation"
									className="px-3 py-1.5 font-medium text-muted-foreground text-xs"
								>
									{item.group}
								</div>
							)}
							<button
								type="button"
								id={`${listId}-${index}`}
								role="option"
								aria-label={display(item)}
								tabIndex={-1}
								disabled={item.disabled}
								aria-selected={index === active && !item.disabled}
								aria-disabled={item.disabled || undefined}
								// キーボードはフォーカスを維持するため入力欄で扱う。
								onMouseDown={(e) => e.preventDefault()}
								onClick={() => choose(item.id)}
								className="flex w-full cursor-default gap-2 px-3 py-1.5 text-left disabled:opacity-50 aria-selected:bg-accent aria-selected:text-accent-foreground"
							>
								{item.code && (
									<span className="num min-w-10 shrink-0 text-muted-foreground">
										{item.code}
									</span>
								)}
								<span className="break-words">{item.label}</span>
							</button>
						</Fragment>
					))}
				</div>
			)}
		</div>
	)
}
