import mermaid, { type MermaidConfig } from 'mermaid';
import { useEffect, useId, useRef, useState } from 'react';

interface FerridriverMermaidProps {
  code: string;
}

function getThemeCss(isDark: boolean): string {
  const base = `
    .node rect, .node polygon, .node path, .node .label-container { rx: 10px; ry: 10px; stroke-width: 1.5px; filter: none; }
    .cluster rect { rx: 12px; ry: 12px; stroke-dasharray: 5 4; stroke-width: 1.25px; filter: none; }
    .cluster-label span, .cluster-label p {
      font-family: "JetBrains Mono", ui-monospace, SFMono-Regular, monospace;
      font-size: 11px;
      font-weight: 600;
      letter-spacing: 0.06em;
      text-transform: uppercase;
    }
    .nodeLabel, .cluster-label { line-height: 1.38; font-size: 13px; font-weight: 500; }
    .nodeLabel p, .edgeLabel p, .cluster-label p { margin: 0; padding: 0; line-height: 1.38; }
    .edgeLabel {
      font-family: "JetBrains Mono", ui-monospace, SFMono-Regular, monospace;
      font-size: 11px;
      padding: 2px 6px;
      border-radius: 5px;
    }
    rect.actor { rx: 8px; ry: 8px; }
    rect.note { rx: 8px; ry: 8px; stroke-width: 1.25px; }
  `;

  if (isDark) {
    return `${base}
      .cluster rect { fill: rgba(222, 165, 132, 0.05); stroke: rgba(222, 165, 132, 0.28); }
      .cluster-label span, .cluster-label p { color: #dea584; }
      .node.fdCopper .label-container, .node.fdCopper rect, .node.fdCopper polygon, .node.fdCopper path { fill: #201712; stroke: #dea584; }
      .node.fdCopper .nodeLabel, .node.fdCopper .nodeLabel p { color: #f6e7dc; }
      .node.fdEmerald .label-container, .node.fdEmerald rect, .node.fdEmerald polygon, .node.fdEmerald path { fill: #0e221a; stroke: #4ad493; }
      .node.fdEmerald .nodeLabel, .node.fdEmerald .nodeLabel p { color: #d9f9eb; }
      .node.fdAmber .label-container, .node.fdAmber rect, .node.fdAmber polygon, .node.fdAmber path { fill: #221a0e; stroke: #f5b95b; }
      .node.fdAmber .nodeLabel, .node.fdAmber .nodeLabel p { color: #fef3c7; }
      .node.fdSlate .label-container, .node.fdSlate rect, .node.fdSlate polygon, .node.fdSlate path { fill: #151821; stroke: rgba(236, 232, 225, 0.3); }
      .node.fdSlate .nodeLabel, .node.fdSlate .nodeLabel p { color: #ece8e1; }
      .flowchart-link { stroke: #7a8191; }
      .arrowheadPath, marker path { fill: #dea584; stroke: #dea584; }
      .edgeLabel { color: #c8cdd8; background-color: #0f1117; }
      .messageText { fill: #ece8e1; }
      .loopLine { stroke: rgba(222, 165, 132, 0.35); }
      .labelBox { fill: #1f1712; stroke: rgba(222, 165, 132, 0.4); }
      .labelText, .loopText { fill: #f4d6c2; }
      rect.note { fill: rgba(74, 212, 147, 0.12); stroke: rgba(74, 212, 147, 0.45); }
      text.noteText, text.noteText tspan { fill: #d9f9eb; }
    `;
  }

  return `${base}
    .cluster rect { fill: #f7f4ee; stroke: rgba(166, 87, 40, 0.28); }
    .cluster-label span, .cluster-label p { color: #a65728; }
    .node.fdCopper .label-container, .node.fdCopper rect, .node.fdCopper polygon, .node.fdCopper path { fill: #fdf6f0; stroke: #c97b4a; }
    .node.fdCopper .nodeLabel, .node.fdCopper .nodeLabel p { color: #431f0a; }
    .node.fdEmerald .label-container, .node.fdEmerald rect, .node.fdEmerald polygon, .node.fdEmerald path { fill: #eefbf5; stroke: #0f7d58; }
    .node.fdEmerald .nodeLabel, .node.fdEmerald .nodeLabel p { color: #0b4d36; }
    .node.fdAmber .label-container, .node.fdAmber rect, .node.fdAmber polygon, .node.fdAmber path { fill: #fef9ee; stroke: #c2780c; }
    .node.fdAmber .nodeLabel, .node.fdAmber .nodeLabel p { color: #5c3405; }
    .node.fdSlate .label-container, .node.fdSlate rect, .node.fdSlate polygon, .node.fdSlate path { fill: #ffffff; stroke: rgba(28, 30, 36, 0.24); }
    .node.fdSlate .nodeLabel, .node.fdSlate .nodeLabel p { color: #14161b; }
    rect.note { fill: #eefbf5; stroke: rgba(15, 125, 88, 0.4); }
    text.noteText, text.noteText tspan { fill: #0b4d36; }
  `;
}

function getMermaidConfig(isDark: boolean): MermaidConfig {
  const shared = {
    securityLevel: 'loose' as const,
    startOnLoad: false,
    theme: 'base' as const,
    look: 'neo' as const,
    fontFamily: 'Inter, -apple-system, BlinkMacSystemFont, sans-serif',
    themeCSS: getThemeCss(isDark),
    flowchart: {
      curve: 'basis' as const,
      nodeSpacing: 34,
      rankSpacing: 44,
      padding: 20,
      wrappingWidth: 260,
      htmlLabels: true,
    },
    sequence: {
      mirrorActors: false,
      actorMargin: 32,
      width: 150,
      height: 46,
      messageMargin: 34,
      boxMargin: 10,
      noteMargin: 12,
      diagramMarginX: 16,
      diagramMarginY: 16,
      useMaxWidth: true,
    },
  };

  if (isDark) {
    return {
      ...shared,
      themeVariables: {
        darkMode: true,
        background: 'transparent',
        fontFamily: 'Inter, -apple-system, BlinkMacSystemFont, sans-serif',
        fontSize: '13px',
        primaryColor: '#1f1712',
        primaryTextColor: '#f3efe9',
        primaryBorderColor: '#dea584',
        secondaryColor: '#0e221a',
        secondaryTextColor: '#d9f9eb',
        secondaryBorderColor: '#4ad493',
        tertiaryColor: '#221a0e',
        tertiaryTextColor: '#fef3c7',
        tertiaryBorderColor: '#f5b95b',
        lineColor: '#7a8191',
        textColor: '#ece8e1',
        mainBkg: '#151821',
        nodeBorder: '#dea584',
        clusterBkg: 'rgba(222, 165, 132, 0.05)',
        clusterBorder: 'rgba(222, 165, 132, 0.3)',
        defaultLinkColor: '#7a8191',
        titleColor: '#f3efe9',
        edgeLabelBackground: '#0f1117',
        actorBkg: '#171a22',
        actorBorder: '#dea584',
        actorTextColor: '#f3efe9',
        actorLineColor: 'rgba(222, 165, 132, 0.32)',
        signalColor: '#9ea4b3',
        signalTextColor: '#ece8e1',
        labelBoxBkgColor: '#1f1712',
        labelBoxBorderColor: 'rgba(222, 165, 132, 0.4)',
        labelTextColor: '#f4d6c2',
        loopTextColor: '#f4d6c2',
        noteBkgColor: 'rgba(74, 212, 147, 0.12)',
        noteBorderColor: 'rgba(74, 212, 147, 0.45)',
        noteTextColor: '#d9f9eb',
        sequenceNumberColor: '#0c0d10',
      },
    };
  }

  return {
    ...shared,
    themeVariables: {
      darkMode: false,
      background: 'transparent',
      fontFamily: 'Inter, -apple-system, BlinkMacSystemFont, sans-serif',
      fontSize: '13px',
      primaryColor: '#fdf6f0',
      primaryTextColor: '#431f0a',
      primaryBorderColor: '#c97b4a',
      secondaryColor: '#eefbf5',
      secondaryTextColor: '#0b4d36',
      secondaryBorderColor: '#0f7d58',
      tertiaryColor: '#fef9ee',
      tertiaryTextColor: '#5c3405',
      tertiaryBorderColor: '#c2780c',
      lineColor: '#6b7280',
      textColor: '#14161b',
      mainBkg: '#ffffff',
      nodeBorder: '#c97b4a',
      clusterBkg: '#f7f4ee',
      clusterBorder: 'rgba(166, 87, 40, 0.28)',
      defaultLinkColor: '#6b7280',
      titleColor: '#14161b',
      edgeLabelBackground: '#fbfaf7',
      actorBkg: '#ffffff',
      actorBorder: '#c97b4a',
      actorTextColor: '#14161b',
      actorLineColor: 'rgba(28, 30, 36, 0.2)',
      signalColor: '#505562',
      signalTextColor: '#14161b',
      labelBoxBkgColor: '#fdf6f0',
      labelBoxBorderColor: 'rgba(201, 123, 74, 0.4)',
      labelTextColor: '#844119',
      loopTextColor: '#844119',
      noteBkgColor: '#eefbf5',
      noteBorderColor: 'rgba(15, 125, 88, 0.35)',
      noteTextColor: '#0b4d36',
      sequenceNumberColor: '#ffffff',
    },
  };
}

export default function FerridriverMermaid({ code }: FerridriverMermaidProps) {
  const id = `fd-diag-${useId().replace(/[^a-zA-Z0-9_-]/g, '')}`;
  const [svg, setSvg] = useState('');
  const [zoom, setZoom] = useState(1);
  const [renderError, setRenderError] = useState(false);
  const lastKey = useRef<string | null>(null);

  useEffect(() => {
    let cancelled = false;

    const render = async () => {
      const rootClass = document.documentElement.classList;
      const isDark =
        rootClass.contains('dark') || rootClass.contains('rp-dark');
      const key = `${isDark ? 'dark' : 'light'}:${code}`;
      if (lastKey.current === key) return;
      lastKey.current = key;

      try {
        mermaid.initialize(getMermaidConfig(isDark));
        const { svg: rendered } = await mermaid.render(
          `${id}-${isDark ? 'd' : 'l'}`,
          code,
        );
        const shadowCss = isDark
          ? 'filter:drop-shadow(0 4px 12px rgba(0,0,0,0.45));'
          : 'filter:drop-shadow(0 2px 6px rgba(17,18,22,0.08));';
        const cleaned = rendered.replace(
          /filter:\s*drop-shadow\([^;]*\);?/g,
          shadowCss,
        );
        if (!cancelled) {
          setSvg(cleaned);
          setRenderError(false);
        }
      } catch {
        lastKey.current = null;
        if (!cancelled) setRenderError(true);
      }
    };

    void render();
    const observer = new MutationObserver(() => {
      void render();
    });
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['class'],
    });

    return () => {
      cancelled = true;
      observer.disconnect();
    };
  }, [code, id]);

  if (renderError) return null;

  const zoomOut = () => setZoom((z) => Math.max(0.7, +(z - 0.15).toFixed(2)));
  const zoomIn = () => setZoom((z) => Math.min(1.6, +(z + 0.15).toFixed(2)));
  const zoomReset = () => setZoom(1);

  return (
    <div className="fd-diagram-card">
      <div className="fd-diagram-toolbar">
        <span className="fd-diagram-badge">DIAGRAM</span>
        <fieldset className="fd-diagram-controls" aria-label="Diagram zoom">
          <button
            type="button"
            className="fd-diagram-btn"
            onClick={zoomOut}
            aria-label="Zoom out diagram"
          >
            −
          </button>
          <button
            type="button"
            className="fd-diagram-btn fd-diagram-btn-pct"
            onClick={zoomReset}
            aria-label="Reset diagram zoom"
          >
            {Math.round(zoom * 100)}%
          </button>
          <button
            type="button"
            className="fd-diagram-btn"
            onClick={zoomIn}
            aria-label="Zoom in diagram"
          >
            +
          </button>
        </fieldset>
      </div>
      <div className="fd-diagram-canvas">
        <div
          className="fd-diagram-svg"
          style={
            zoom !== 1
              ? { transform: `scale(${zoom})`, transformOrigin: 'top center' }
              : undefined
          }
          // biome-ignore lint/security/noDangerouslySetInnerHtml: Mermaid renders sanitized SVG
          dangerouslySetInnerHTML={{ __html: svg }}
        />
      </div>
    </div>
  );
}
