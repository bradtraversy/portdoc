import { useEffect, useState, type ReactNode } from 'react'
import { CheckCircle2, RotateCw, TriangleAlert, X } from 'lucide-react'
import type { Service } from '../lib/types'
import { postRestart, type RestartResult } from '../lib/restart'
import { Button } from './ui/button'

interface RestartDialogProps {
  service: Service
  onClose: () => void
  onChanged: () => void
}

type Phase = 'confirm' | 'working' | 'escalate' | 'result' | 'error'

export function RestartDialog({ service, onClose, onChanged }: RestartDialogProps) {
  const [phase, setPhase] = useState<Phase>('confirm')
  const [result, setResult] = useState<RestartResult | null>(null)
  const [message, setMessage] = useState('')
  const blockedReason = service.restartable
    ? service.pid === undefined
      ? 'Service has no readable owner PID'
      : undefined
    : (service.restart_blocked_reason ?? 'Service cannot be restarted safely')

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && phase !== 'working') onClose()
    }
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [phase, onClose])

  const restart = async (force: boolean) => {
    if (blockedReason) return
    setPhase('working')
    setMessage('')
    try {
      const next = await postRestart(service, force)
      setResult(next)
      if (next.outcome === 'still_listening' && !force) {
        setPhase('escalate')
        return
      }
      setPhase('result')
      if (next.outcome !== 'still_listening') onChanged()
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error))
      setPhase('error')
    }
  }

  const field = (label: string, value: string) => (
    <div className="flex gap-2">
      <span className="w-16 flex-none text-faint">{label}</span>
      <span className="min-w-0 break-words font-mono text-text">{value}</span>
    </div>
  )

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4"
      onClick={(event) => event.target === event.currentTarget && phase !== 'working' && onClose()}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="restart-dialog-title"
        className="w-full max-w-md rounded-lg border border-border bg-surface shadow-xl"
      >
        <div className="flex items-center gap-2 border-b border-border px-4 py-3">
          <RotateCw className="size-4 text-accent" />
          <h2 id="restart-dialog-title" className="text-sm font-semibold">
            {dialogTitle(phase, service)}
          </h2>
          {phase !== 'working' && (
            <button className="ml-auto text-faint hover:text-text" onClick={onClose} title="Close">
              <X className="size-4" />
            </button>
          )}
        </div>

        <div className="space-y-3 px-4 py-3.5 text-sm">
          <div className="space-y-1 rounded-md border border-border bg-surface-2 px-3 py-2 text-xs">
            {field('Port', `:${service.port}`)}
            {service.pid !== undefined && field('PID', String(service.pid))}
            {service.command && field('Command', service.command)}
            {service.cwd && field('Path', service.cwd)}
          </div>

          {blockedReason && phase === 'confirm' && (
            <Status variant="danger">{blockedReason}</Status>
          )}
          {!blockedReason && phase === 'confirm' && (
            <p className="text-muted">
              PortDoc will request a normal stop, verify the port, wait briefly for a supervisor,
              and relaunch only if the port stays free.
            </p>
          )}
          {phase === 'working' && (
            <p className="text-muted">Stopping, checking the port, and starting the replacement.</p>
          )}
          {phase === 'escalate' && (
            <Status variant="warn">
              The process ignored the normal stop and is still listening. Force restart ends it
              immediately without cleanup, then attempts the same verified relaunch.
            </Status>
          )}
          {phase === 'result' && result && <ResultMessage result={result} port={service.port} />}
          {phase === 'error' && <Status variant="danger">{message}</Status>}
        </div>

        <div className="flex justify-end gap-2 border-t border-border px-4 py-3">
          {phase === 'confirm' && (
            <>
              <Button variant="ghost" onClick={onClose}>
                Cancel
              </Button>
              <Button
                variant="accent"
                disabled={Boolean(blockedReason)}
                title={blockedReason}
                onClick={() => void restart(false)}
              >
                Restart service
              </Button>
            </>
          )}
          {phase === 'working' && (
            <Button variant="ghost" disabled>
              Working
            </Button>
          )}
          {phase === 'escalate' && (
            <>
              <Button variant="ghost" onClick={onClose}>
                Leave it running
              </Button>
              <Button variant="danger" onClick={() => void restart(true)}>
                Force restart
              </Button>
            </>
          )}
          {(phase === 'result' || phase === 'error') && (
            <Button variant="ghost" onClick={onClose}>
              Close
            </Button>
          )}
        </div>
      </div>
    </div>
  )
}

function dialogTitle(phase: Phase, service: Service): string {
  if (phase === 'escalate') return 'Force restart?'
  if (phase === 'result') return 'Restart result'
  if (phase === 'error') return 'Restart failed'
  return `Restart ${service.process_name ?? 'service'}?`
}

function Status({
  variant,
  children,
}: {
  variant: 'warn' | 'danger'
  children: ReactNode
}) {
  return (
    <p className={`flex items-start gap-2 ${variant === 'danger' ? 'text-danger' : 'text-warn'}`}>
      <TriangleAlert className="mt-0.5 size-4 flex-none" />
      <span>{children}</span>
    </p>
  )
}

function ResultMessage({ result, port }: { result: RestartResult; port: number }) {
  switch (result.outcome) {
    case 'restarted':
      return (
        <Success>
          PortDoc started a replacement on :{port}
          {result.pid !== undefined ? ` with PID ${result.pid}` : ''}.
        </Success>
      )
    case 'supervisor_restarted':
      return (
        <Success>
          A supervisor started the matching replacement
          {result.pid !== undefined ? ` with PID ${result.pid}` : ''}. PortDoc did not launch a
          duplicate.
        </Success>
      )
    case 'still_listening':
      return <Status variant="danger">The process is still listening after the force stop.</Status>
    case 'port_replaced':
      return (
        <Status variant="warn">
          Another process claimed :{port}
          {result.pid !== undefined ? ` with PID ${result.pid}` : ''}. PortDoc did not launch a
          duplicate.
        </Status>
      )
    case 'not_listening':
      return (
        <Status variant="warn">
          The replacement launched but did not return to :{port} within the verification window.
        </Status>
      )
  }
}

function Success({ children }: { children: ReactNode }) {
  return (
    <p className="flex items-start gap-2 text-ok">
      <CheckCircle2 className="mt-0.5 size-4 flex-none" />
      <span>{children}</span>
    </p>
  )
}
