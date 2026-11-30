import { Component, type ErrorInfo, type ReactNode, useState } from "react";
import { AlertTriangle, Copy, RefreshCw } from "lucide-react";
import { useI18n } from "../../i18n";
import { frontendErrorText, reportFrontendFailure, type FrontendReportResult } from "./frontendErrors";

interface Props {
  children: ReactNode;
  stage: string;
  resetKey: string;
  onNavigate: (target: string) => void;
}
interface State {
  error: Error | null;
  componentStack: string;
  report: FrontendReportResult | null;
}
export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null, componentStack: "", report: null };
  private active = true;
  componentDidMount(): void { this.active = true; }
  static getDerivedStateFromError(error: unknown): Partial<State> {
    return { error: error instanceof Error ? error : new Error(frontendErrorText(error)), report: null };
  }
  componentDidCatch(error: Error, info: ErrorInfo): void {
    this.setState({ componentStack: info.componentStack ?? "" });
    void reportFrontendFailure(this.props.stage, error, { route: this.props.resetKey, componentStack: info.componentStack }).then(report => {
      if (this.active && this.state.error === error) this.setState({ report });
    });
  }
  componentDidUpdate(previous: Props): void {
    if (previous.resetKey !== this.props.resetKey && this.state.error) this.reset();
  }
  componentWillUnmount(): void { this.active = false; }
  private reset = () => this.setState({ error: null, componentStack: "", report: null });
  render(): ReactNode {
    return this.state.error ? <RecoveryCard error={this.state.error} componentStack={this.state.componentStack} report={this.state.report} onReset={this.reset} onNavigate={this.props.onNavigate}/> : this.props.children;
  }
}
function RecoveryCard({ error, componentStack, report, onReset, onNavigate }: {
  error: Error; componentStack: string; report: FrontendReportResult | null;
  onReset: () => void; onNavigate: (target: string) => void;
}) {
  const { t } = useI18n();
  const [copyError, setCopyError] = useState("");
  const copyAndNavigate = async () => {
    try {
      await navigator.clipboard.writeText(frontendErrorText(`${frontendErrorText(error)}\n${componentStack}`));
      onNavigate("settings:diagnostics");
    } catch (failure) { setCopyError(t("recovery.copyFailed", { error: frontendErrorText(failure) })); }
  };
  return <div className="recovery-container"><section className="recovery-card" role="alert">
    <AlertTriangle size={34}/><h2>{t("recovery.title")}</h2><p>{t("recovery.hint")}</p>
    <pre className="recovery-summary">{frontendErrorText(error.message)}</pre>
    <p className={`recovery-report ${report?.status === "saved" ? "success-text" : "warning-text"}`}>{t(`recovery.report.${report?.status ?? "pending"}`)}</p>
    {report?.reason && <details><summary>{t("recovery.reportReason")}</summary><pre>{report.reason}</pre></details>}
    {copyError && <p className="danger-text">{copyError}</p>}
    <div className="actions"><button className="btn btn-primary" onClick={onReset}><RefreshCw size={14}/>{t("recovery.reload")}</button><button className="btn" onClick={() => void copyAndNavigate()}><Copy size={14}/>{t("recovery.copyAndDiagnose")}</button></div>
  </section></div>;
}
