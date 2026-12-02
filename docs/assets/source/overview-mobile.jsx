// Exported from the SugarBun Paper master; styles use tokens.css.
export default function Diagram() {
  return (
    <div style={{ backgroundColor: '#F7F3EA', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', fontSize: '12px', fontSynthesis: 'none', lineHeight: '16px', MozOsxFontSmoothing: 'grayscale', overflow: 'clip', overflowWrap: 'anywhere', position: 'relative', WebkitFontSmoothing: 'antialiased' }}>
      <div style={{ boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '18px', left: '40px', position: 'absolute', top: '38px' }}>
        <div style={{ boxSizing: 'border-box', color: '#0E251B', fontFamily: '"Geist", system-ui, sans-serif', fontSize: '52px', fontWeight: 500, letterSpacing: '-0.035em', lineHeight: '56px', whiteSpace: 'pre-wrap' }}>
          From function<br />to JSON.
        </div>
        <div style={{ boxSizing: 'border-box', color: '#0E251B', fontFamily: '"Geist", system-ui, sans-serif', fontSize: '27px', lineHeight: '36px' }}>
          Call from Python, the CLI, or C.
        </div>
      </div>
      <div style={{ backgroundColor: '#F7F3EA', borderColor: '#12492E', borderRadius: '20px', borderStyle: 'solid', borderWidth: '2px', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '16px', height: '170px', left: '40px', padding: '28px', position: 'absolute', top: '260px', width: '560px' }}>
        <div style={{ boxSizing: 'border-box', color: '#0E251B', fontFamily: '"Geist", system-ui, sans-serif', fontSize: '36px', fontWeight: 500, lineHeight: '42px' }}>
          Prepare source
        </div>
        <div style={{ boxSizing: 'border-box', color: '#0E251B', fontFamily: '"Geist", system-ui, sans-serif', fontSize: '27px', lineHeight: '36px' }}>
          Bundle JS/TS before execution.
        </div>
      </div>
      <div style={{ backgroundColor: '#0E251B', borderColor: '#0E251B', borderRadius: '20px', borderStyle: 'solid', borderWidth: '2px', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '16px', height: '170px', left: '40px', padding: '28px', position: 'absolute', top: '480px', width: '560px' }}>
        <div style={{ boxSizing: 'border-box', color: '#F7F3EA', fontFamily: '"Geist", system-ui, sans-serif', fontSize: '36px', fontWeight: 500, lineHeight: '42px' }}>
          Run the function
        </div>
        <div style={{ boxSizing: 'border-box', color: '#F7F3EA', fontFamily: '"Geist", system-ui, sans-serif', fontSize: '27px', lineHeight: '36px' }}>
          JavaScriptCore runs in a worker.
        </div>
      </div>
      <div style={{ backgroundColor: '#CCF664', borderColor: '#CCF664', borderRadius: '20px', borderStyle: 'solid', borderWidth: '2px', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '16px', height: '170px', left: '40px', padding: '28px', position: 'absolute', top: '700px', width: '560px' }}>
        <div style={{ boxSizing: 'border-box', color: '#0E251B', fontFamily: '"Geist", system-ui, sans-serif', fontSize: '36px', fontWeight: 500, lineHeight: '42px' }}>
          Get the result
        </div>
        <div style={{ boxSizing: 'border-box', color: '#0E251B', fontFamily: '"Geist", system-ui, sans-serif', fontSize: '27px', lineHeight: '36px' }}>
          JSON returns. Logs stay on stderr.
        </div>
      </div>
      <svg width="28" height="250" viewBox="0 0 28 250" xmlns="http://www.w3.org/2000/svg" style={{ position: 'absolute', left: '306px', top: '440px', display: 'inline-block' }}>
        <path d="M14 0V30M2 18L14 30L26 18M14 220V250M2 238L14 250L26 238" fill="none" stroke="#12492E" strokeWidth="3" />
      </svg>
      <div style={{ boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '20px', left: '40px', position: 'absolute', top: '920px', width: '560px' }}>
        <div style={{ boxSizing: 'border-box', color: '#12492E', fontFamily: '"Geist", system-ui, sans-serif', fontSize: '27px', lineHeight: '37px', whiteSpace: 'pre-wrap' }}>
          The parent brokers granted network<br />access and file reads.
        </div>
        <div style={{ boxSizing: 'border-box', color: '#12492E', fontFamily: '"Geist", system-ui, sans-serif', fontSize: '27px', lineHeight: '37px', whiteSpace: 'pre-wrap' }}>
          Kernel confinement is Linux strict only.<br />macOS has a different isolation model.
        </div>
      </div>
    </div>
  );
}

