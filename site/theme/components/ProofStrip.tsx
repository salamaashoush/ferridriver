import { PROOF_METRICS } from '../data/landingData';

export function ProofStrip() {
  return (
    <section className="fd-proof" aria-label="Key metrics">
      <div className="fd-container">
        <div className="fd-proof-grid">
          {PROOF_METRICS.map((metric) => (
            <div key={metric.value} className="fd-proof-cell">
              <div className="fd-proof-value">{metric.value}</div>
              <div className="fd-proof-label">{metric.label}</div>
              <p className="fd-proof-detail">{metric.detail}</p>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}
