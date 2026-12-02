// Exported from the SugarBun Paper master; styles use tokens.css.
export default function Diagram() {
  return (
    <div style={{ backgroundColor: 'var(--color-paper)', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', fontSize: '12px', fontSynthesis: 'none', lineHeight: '16px', MozOsxFontSmoothing: 'grayscale', overflow: 'clip', overflowWrap: 'anywhere', position: 'relative', WebkitFontSmoothing: 'antialiased' }}>
      <div style={{ boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '16px', left: '64px', position: 'absolute', top: '50px' }}>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-ink)', fontFamily: 'var(--font-sans)', fontSize: '50px', fontWeight: 500, letterSpacing: '-0.035em', lineHeight: '56px' }}>
          From function to JSON.
        </div>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-ink)', fontFamily: 'var(--font-sans)', fontSize: '23px', lineHeight: '32px' }}>
          Call SugarBun from Python, the CLI, or C.
        </div>
      </div>
      <div style={{ backgroundColor: '#F7F3EA', borderColor: '#12492E', borderRadius: '18px', borderStyle: 'solid', borderWidth: '1px', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '22px', height: '242px', left: '64px', padding: '28px', position: 'absolute', top: '226px', width: '304px' }}>
        <div style={{ boxSizing: 'border-box', color: '#12492E', fontFamily: 'var(--font-mono)', fontSize: '15px', letterSpacing: '0.04em', lineHeight: '18px' }}>
          TRUSTED HOST
        </div>
        <div style={{ boxSizing: 'border-box', color: '#0E251B', fontFamily: 'var(--font-sans)', fontSize: '29px', fontWeight: 500, letterSpacing: '-0.025em', lineHeight: '34px' }}>
          Prepare source
        </div>
        <div style={{ boxSizing: 'border-box', color: '#0E251B', fontFamily: 'var(--font-sans)', fontSize: '20px', lineHeight: '29px', whiteSpace: 'pre-wrap' }}>
          Bundle JS/TS source<br />before execution.
        </div>
      </div>
      <div style={{ backgroundColor: '#0E251B', borderColor: '#0E251B', borderRadius: '18px', borderStyle: 'solid', borderWidth: '1px', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '22px', height: '242px', left: '448px', padding: '28px', position: 'absolute', top: '226px', width: '304px' }}>
        <div style={{ boxSizing: 'border-box', color: '#CCF664', fontFamily: 'var(--font-mono)', fontSize: '15px', letterSpacing: '0.04em', lineHeight: '18px' }}>
          SEPARATE WORKER
        </div>
        <div style={{ boxSizing: 'border-box', color: '#F7F3EA', fontFamily: 'var(--font-sans)', fontSize: '29px', fontWeight: 500, letterSpacing: '-0.025em', lineHeight: '34px' }}>
          Run the function
        </div>
        <div style={{ boxSizing: 'border-box', color: '#F7F3EA', fontFamily: 'var(--font-sans)', fontSize: '20px', lineHeight: '29px', whiteSpace: 'pre-wrap' }}>
          JavaScriptCore evaluates<br />the module and calls it.
        </div>
      </div>
      <div style={{ backgroundColor: '#CCF664', borderColor: '#CCF664', borderRadius: '18px', borderStyle: 'solid', borderWidth: '1px', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '22px', height: '242px', left: '832px', padding: '28px', position: 'absolute', top: '226px', width: '304px' }}>
        <div style={{ boxSizing: 'border-box', color: '#12492E', fontFamily: 'var(--font-mono)', fontSize: '15px', letterSpacing: '0.04em', lineHeight: '18px' }}>
          YOUR APPLICATION
        </div>
        <div style={{ boxSizing: 'border-box', color: '#0E251B', fontFamily: 'var(--font-sans)', fontSize: '29px', fontWeight: 500, letterSpacing: '-0.025em', lineHeight: '34px' }}>
          Get the result
        </div>
        <div style={{ boxSizing: 'border-box', color: '#0E251B', fontFamily: 'var(--font-sans)', fontSize: '20px', lineHeight: '29px', whiteSpace: 'pre-wrap' }}>
          JSON comes back.<br />Logs stay on stderr.
        </div>
      </div>
      <svg width="438" height="30" viewBox="0 0 438 30" xmlns="http://www.w3.org/2000/svg" style={{ position: 'absolute', left: '380px', top: '329px', display: 'inline-block' }}>
        <path d="M0 15H52M40 5L52 15L40 25M384 15H436M424 5L436 15L424 25" fill="none" stroke="#12492E" strokeWidth="3" />
      </svg>
      <div style={{ boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '22px', left: '64px', position: 'absolute', top: '516px', width: '1072px' }}>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-ink)', fontFamily: 'var(--font-sans)', fontSize: '23px', lineHeight: '32px' }}>
          The parent brokers granted network access and file reads.
        </div>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-forest)', fontFamily: 'var(--font-sans)', fontSize: '18px', lineHeight: '26px', whiteSpace: 'pre-wrap' }}>
          Linux and macOS strict use different kernel policies. Compatibility mode opts out.<br />Warm workers and optional stateful sessions reuse the execution worker.
        </div>
      </div>
    </div>
  );
}

