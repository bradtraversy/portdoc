import { createContext, useContext } from 'react'
import type { Service } from './types'

export const RestartContext = createContext<(service: Service) => void>(() => {})

export function useRequestRestart() {
  return useContext(RestartContext)
}

export type RestartOutcome =
  | 'restarted'
  | 'supervisor_restarted'
  | 'still_listening'
  | 'port_replaced'
  | 'not_listening'

export interface RestartResult {
  outcome: RestartOutcome
  pid?: number
}

interface RestartRequestBody {
  service_id: string
  pid: number
  force: boolean
}

function requestBody(service: Service, force: boolean): RestartRequestBody {
  if (service.pid === undefined) throw new Error('Service has no readable owner PID')
  return {
    service_id: service.id,
    pid: service.pid,
    force,
  }
}

export async function postRestart(service: Service, force: boolean): Promise<RestartResult> {
  const response = await fetch('/api/restart', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(requestBody(service, force)),
  })
  const body = (await response.json()) as RestartResult & { error?: string }
  if (!response.ok) throw new Error(body.error ?? `restart failed (${response.status})`)
  return body
}
