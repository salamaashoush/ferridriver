import { ArchitectureDiagram } from './ArchitectureDiagram';
import { BenchmarkComparisonSection } from './BenchmarkComparisonSection';
import { FinalCtaFooter } from './FinalCtaFooter';
import { FourSurfacesSection } from './FourSurfacesSection';
import { HeroSection } from './HeroSection';
import { LlmsMcpSection } from './LlmsMcpSection';
import { ProofStrip } from './ProofStrip';
import { RustEcosystemSection } from './RustEcosystemSection';

export function LandingPage() {
  return (
    <main className="fd-landing">
      <HeroSection />
      <ProofStrip />
      <FourSurfacesSection />
      <ArchitectureDiagram />
      <RustEcosystemSection />
      <BenchmarkComparisonSection />
      <LlmsMcpSection />
      <FinalCtaFooter />
    </main>
  );
}
