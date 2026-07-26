import { useState } from 'react'
import { TriangleAlert } from 'lucide-react'
import { useSnapshot } from './lib/useSnapshot'
import { StopAllContext, StopContext, type StopAllRequest } from './lib/stop'
import { RestartContext } from './lib/restart'
import { ConfigContext, useConfigState } from './lib/config'
import { InspectContext, type InspectTarget } from './lib/inspect'
import type { ProjectGroup, Service } from './lib/types'
import { TopBar } from './components/TopBar'
import { TabBar, type TabId } from './components/TabBar'
import { AdvancedView } from './components/AdvancedView'
import { DashboardView } from './components/DashboardView'
import { DockerView } from './components/DockerView'
import { ProjectGroups } from './components/ProjectGroups'
import { ServicesTable } from './components/ServicesTable'
import { StopDialog } from './components/StopDialog'
import { StopAllDialog } from './components/StopAllDialog'
import { RestartDialog } from './components/RestartDialog'
import { InspectDrawer } from './components/InspectDrawer'
import { ProjectDrawer } from './components/ProjectDrawer'
import { Button } from './components/ui/button'

export default function App() {
  const [tab, setTab] = useState<TabId>('dashboard')
  const [query, setQuery] = useState('')
  const [stopTarget, setStopTarget] = useState<Service | null>(null)
  const [stopAllTarget, setStopAllTarget] = useState<StopAllRequest | null>(null)
  const [restartTarget, setRestartTarget] = useState<Service | null>(null)
  const [inspect, setInspect] = useState<InspectTarget | null>(null)
  const [projectTarget, setProjectTarget] = useState<ProjectGroup | null>(null)
  const { snapshot, error, loading, fetchedAt, refresh } = useSnapshot()
  const configState = useConfigState()

  // the two drawers never stack: opening one closes the other
  const openInspect = (target: InspectTarget) => {
    setProjectTarget(null)
    setInspect(target)
  }
  const openProject = (project: ProjectGroup) => {
    setInspect(null)
    setProjectTarget(project)
  }

  // typing anywhere jumps to the Services tab with the query applied
  const searchFrom = (q: string) => {
    setQuery(q)
    if (q && tab !== 'services') setTab('services')
  }

  return (
    <StopContext.Provider value={setStopTarget}>
    <RestartContext.Provider value={setRestartTarget}>
    <StopAllContext.Provider value={setStopAllTarget}>
    <InspectContext.Provider value={openInspect}>
    <ConfigContext.Provider value={configState}>
    <div className="min-h-screen">
      <TopBar
        fetchedAt={fetchedAt}
        refreshing={loading}
        onRefresh={() => void refresh()}
        query={query}
        onQueryChange={searchFrom}
      />
      <TabBar active={tab} onSelect={setTab} snapshot={snapshot} />
      <main className="mx-auto grid max-w-[1180px] content-start gap-4 p-5 pb-12">
        {error && (
          <div className="flex items-center gap-3 rounded-lg border border-danger/30 bg-danger/10 px-3.5 py-2.5 text-sm">
            <TriangleAlert className="size-3.5 flex-none text-danger" />
            <span>
              <strong className="font-semibold">Snapshot failed:</strong> {error}
            </span>
            <Button size="sm" className="ml-auto" onClick={() => void refresh()}>
              Retry
            </Button>
          </div>
        )}
        {!snapshot && !error && <p className="text-sm text-faint">Loading snapshot</p>}
        {snapshot && tab === 'dashboard' && <DashboardView snapshot={snapshot} />}
        {snapshot && tab === 'projects' && (
          <ProjectGroups snapshot={snapshot} detailed onProjectOpen={openProject} />
        )}
        {snapshot && tab === 'services' && (
          <ServicesTable snapshot={snapshot} query={query} onQueryChange={setQuery} />
        )}
        {snapshot && tab === 'docker' && <DockerView snapshot={snapshot} />}
        {snapshot && tab === 'advanced' && <AdvancedView />}
      </main>
      {snapshot && inspect && (
        <InspectDrawer target={inspect} snapshot={snapshot} onClose={() => setInspect(null)} />
      )}
      {snapshot && projectTarget && (
        <ProjectDrawer
          project={projectTarget}
          snapshot={snapshot}
          onClose={() => setProjectTarget(null)}
        />
      )}
      {stopAllTarget && (
        <StopAllDialog
          projectName={stopAllTarget.projectName}
          services={stopAllTarget.services}
          onClose={() => setStopAllTarget(null)}
        />
      )}
      {stopTarget && (
        <StopDialog
          service={stopTarget}
          onClose={() => setStopTarget(null)}
          onStopped={() => {
            setStopTarget(null)
            void refresh()
          }}
        />
      )}
      {restartTarget && (
        <RestartDialog
          service={restartTarget}
          onClose={() => setRestartTarget(null)}
          onChanged={() => void refresh()}
        />
      )}
    </div>
    </ConfigContext.Provider>
    </InspectContext.Provider>
    </StopAllContext.Provider>
    </RestartContext.Provider>
    </StopContext.Provider>
  )
}
