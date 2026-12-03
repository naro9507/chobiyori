import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useEffect, useRef, useState } from "react"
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
import { useErrorMessage } from "@/lib/use-error-message"

type Mode = "pair" | "send" | "receive"

type Status = { id: string; peers: string[] } & (
	| {
			phase:
				| "waiting"
				| "connecting"
				| "confirmed"
				| "paired"
				| "sent"
				| "imported"
				| "current"
	  }
	| { phase: "compare"; code: string }
	| { phase: "failed"; error: string }
)

const registeredKey = ["handoff-registered"] as const

function active(status: Status | undefined) {
	return (
		!status ||
		status.phase === "waiting" ||
		status.phase === "connecting" ||
		status.phase === "compare" ||
		status.phase === "confirmed"
	)
}

async function stop(id: string) {
	try {
		await callCommand("handoff_stop", { id })
	} catch {
		// If the window already closed, the Rust session expires on its own.
	}
}

export function HandoffCard({
	onlyReceive = false,
}: {
	onlyReceive?: boolean
}) {
	const t = useTranslations("handoff")
	const errorMessage = useErrorMessage()
	const client = useQueryClient()
	const mounted = useRef(false)
	const running = useRef<string | null>(null)
	const [session, setSession] = useState<{ id: string; mode: Mode } | null>(
		null
	)
	const registered = useQuery({
		queryKey: registeredKey,
		queryFn: () => callCommand<boolean>("handoff_registered"),
		enabled: isTauri(),
		retry: false,
	})
	const status = useQuery({
		queryKey: ["handoff-status", session?.id],
		queryFn: () => callCommand<Status>("handoff_status", { id: session?.id }),
		enabled: session !== null,
		retry: false,
		refetchInterval: (query) =>
			active(query.state.data) && !query.state.error ? 500 : false,
	})
	const phase = status.data?.phase

	useEffect(() => {
		mounted.current = true
		return () => {
			mounted.current = false
			if (running.current) void stop(running.current)
		}
	}, [])

	useEffect(() => {
		if (phase === "imported") void client.invalidateQueries()
		if (phase === "paired")
			void client.invalidateQueries({ queryKey: registeredKey })
	}, [client, phase])

	const start = useMutation({
		mutationFn: (mode: Mode) => callCommand<string>("handoff_start", { mode }),
		onSuccess: (id, mode) => {
			if (!mounted.current) {
				void stop(id)
				return
			}
			running.current = id
			setSession({ id, mode })
		},
	})
	const choose = useMutation({
		mutationFn: (peer: string) =>
			callCommand("handoff_choose", { id: session?.id, peer }),
		onSuccess: () => status.refetch(),
	})
	const confirm = useMutation({
		mutationFn: () => callCommand("handoff_confirm", { id: session?.id }),
		onSuccess: () => status.refetch(),
	})
	const forget = useMutation({
		mutationFn: () => callCommand("handoff_forget"),
		onSuccess: () => client.invalidateQueries({ queryKey: registeredKey }),
	})
	const cancel = useMutation({
		mutationFn: stop,
		onSuccess: () => {
			running.current = null
			setSession(null)
		},
	})

	if (!isTauri()) return null

	const begin = (mode: Mode) => {
		choose.reset()
		confirm.reset()
		start.mutate(mode)
	}
	const data = status.data
	const error =
		(data?.phase === "failed" ? { code: data.error } : null) ??
		start.error ??
		choose.error ??
		confirm.error ??
		forget.error ??
		status.error ??
		registered.error
	const inSession = session !== null && active(data)

	return (
		<Card>
			<CardHeader>
				<CardTitle>{t("title")}</CardTitle>
				<CardDescription>{t("description")}</CardDescription>
			</CardHeader>
			<CardContent className="flex flex-col gap-3">
				{!inSession && registered.data !== undefined && (
					<div className="flex flex-wrap gap-2">
						{registered.data ? (
							<>
								{!onlyReceive && (
									<Button
										type="button"
										variant="outline"
										disabled={start.isPending || forget.isPending}
										onClick={() => begin("send")}
									>
										{t("send")}
									</Button>
								)}
								<Button
									type="button"
									disabled={start.isPending || forget.isPending}
									onClick={() => begin("receive")}
								>
									{t("receive")}
								</Button>
								<Button
									type="button"
									variant="ghost"
									disabled={start.isPending || forget.isPending}
									onClick={() => {
										setSession(null)
										forget.mutate()
									}}
								>
									{t("forget")}
								</Button>
							</>
						) : (
							<Button
								type="button"
								variant="outline"
								disabled={start.isPending}
								onClick={() => begin("pair")}
							>
								{t("pair")}
							</Button>
						)}
					</div>
				)}
				{inSession && (
					<>
						{(!phase || phase === "waiting") && (
							<p role="status" className="text-muted-foreground text-sm">
								{t(
									session.mode === "send"
										? "waitingToSend"
										: session.mode === "pair"
											? "waitingToPair"
											: "waitingToReceive"
								)}
							</p>
						)}
						{phase === "waiting" && session.mode !== "receive" && (
							<p className="text-sm">{t("deviceId", { id: session.id })}</p>
						)}
						{phase === "waiting" && data?.peers.length ? (
							<div className="flex flex-wrap gap-2">
								{data.peers.map((peer) => (
									<Button
										key={peer}
										type="button"
										variant="outline"
										disabled={choose.isPending}
										onClick={() => choose.mutate(peer)}
									>
										{t(
											session.mode === "receive" ? "receiveFrom" : "pairWith",
											{ id: peer }
										)}
									</Button>
								))}
							</div>
						) : null}
						{phase === "connecting" && (
							<p role="status" className="text-sm">
								{t("connecting")}
							</p>
						)}
						{data?.phase === "compare" && (
							<div className="flex flex-col items-start gap-2">
								<p className="text-sm">{t("compare")}</p>
								<p className="font-mono text-xl tracking-widest">{data.code}</p>
								<Button
									type="button"
									disabled={confirm.isPending}
									onClick={() => confirm.mutate()}
								>
									{t("confirm")}
								</Button>
							</div>
						)}
						{phase === "confirmed" && (
							<p role="status" className="text-sm">
								{t("confirming")}
							</p>
						)}
						<Button
							type="button"
							variant="ghost"
							className="self-start"
							disabled={cancel.isPending}
							onClick={() => cancel.mutate(session.id)}
						>
							{t("cancel")}
						</Button>
					</>
				)}
				{(phase === "paired" ||
					phase === "sent" ||
					phase === "imported" ||
					phase === "current") && (
					<p role="status" className="text-sm">
						{t(phase)}
					</p>
				)}
				{error && (
					<p role="alert" className="text-destructive text-sm">
						{errorMessage(error)}
					</p>
				)}
			</CardContent>
		</Card>
	)
}
