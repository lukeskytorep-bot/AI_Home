import {Component, type ErrorInfo, type ReactNode} from 'react';
import {t} from '../domain/packs';

interface Props {
  locale: string;
  children: ReactNode;
}

interface State {
  hasError: boolean;
}

export class PanelErrorBoundary extends Component<Props, State> {
  state: State = {hasError: false};

  static getDerivedStateFromError(): State {
    return {hasError: true};
  }

  componentDidCatch(_error: Error, _info: ErrorInfo) {
    // Error stays isolated inside this panel so the rest of AI Home remains usable.
  }

  render() {
    if (this.state.hasError) {
      const text = (k: string) => t(this.props.locale, k);
      return (
        <section className="setup" role="alert">
          <h3>{text('panel.crashTitle')}</h3>
          <p className="muted">{text('panel.crashBody')}</p>
          <button type="button" onClick={() => this.setState({hasError: false})}>
            {text('panel.reload')}
          </button>
        </section>
      );
    }
    return this.props.children;
  }
}
