// Exported from the SugarBun Paper master; styles use tokens.css.
export default function Diagram() {
  return (
    <div style={{ backgroundColor: 'var(--color-ink)', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', fontSize: '12px', fontSynthesis: 'none', lineHeight: '16px', MozOsxFontSmoothing: 'grayscale', overflow: 'clip', overflowWrap: 'anywhere', position: 'relative', WebkitFontSmoothing: 'antialiased' }}>
      <div style={{ boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '16px', left: '64px', position: 'absolute', top: '50px' }}>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-paper)', fontFamily: 'var(--font-sans)', fontSize: '50px', fontWeight: 500, letterSpacing: '-0.035em', lineHeight: '56px' }}>
          The host grants access. The worker runs code.
        </div>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-paper)', fontFamily: 'var(--font-sans)', fontSize: '23px', lineHeight: '32px' }}>
          Linux strict mode · caller interfaces: Python / CLI / C
        </div>
      </div>
      <div style={{ borderColor: '#F7F3EA', borderRadius: '20px', borderStyle: 'solid', borderWidth: '2px', boxSizing: 'border-box', height: '430px', left: '64px', padding: '30px', position: 'absolute', top: '218px', width: '632px' }}>
        <div style={{ boxSizing: 'border-box', color: '#F7F3EA', fontFamily: 'var(--font-mono)', fontSize: '20px', letterSpacing: '0.04em', lineHeight: '24px' }}>
          TRUSTED HOST
        </div>
      </div>
      <div style={{ borderColor: '#CCF664', borderRadius: '20px', borderStyle: 'solid', borderWidth: '2px', boxSizing: 'border-box', height: '430px', left: '864px', padding: '30px', position: 'absolute', top: '218px', width: '512px' }}>
        <div style={{ boxSizing: 'border-box', color: '#CCF664', fontFamily: 'var(--font-mono)', fontSize: '20px', letterSpacing: '0.04em', lineHeight: '24px' }}>
          UNTRUSTED WORKER
        </div>
      </div>
      <div style={{ backgroundColor: 'var(--color-paper)', borderRadius: '12px', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '9px', height: '106px', left: '96px', padding: '23px', position: 'absolute', top: '310px', width: '568px' }}>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-ink)', fontFamily: 'var(--font-sans)', fontSize: '28px', fontWeight: 500, lineHeight: '32px' }}>
          Source preparation
        </div>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-ink)', fontFamily: 'var(--font-sans)', fontSize: '20px', lineHeight: '28px' }}>
          JS/TS → prepared module · outside worker limits
        </div>
      </div>
      <div style={{ borderColor: 'var(--color-paper)', borderRadius: '12px', borderStyle: 'solid', borderWidth: '1px', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '10px', height: '138px', left: '96px', padding: '23px', position: 'absolute', top: '478px', width: '568px' }}>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-paper)', fontFamily: 'var(--font-sans)', fontSize: '28px', fontWeight: 500, lineHeight: '32px' }}>
          Rust parent / supervisor
        </div>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-paper)', fontFamily: 'var(--font-sans)', fontSize: '20px', lineHeight: '28px', whiteSpace: 'pre-wrap' }}>
          Checks grants; brokers access; limits workers.<br />Application callbacks remain trusted host code.
        </div>
      </div>
      <div style={{ backgroundColor: 'var(--color-mint)', borderRadius: '12px', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '12px', height: '122px', left: '896px', padding: '24px', position: 'absolute', top: '310px', width: '448px' }}>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-ink)', fontFamily: 'var(--font-sans)', fontSize: '30px', fontWeight: 500, lineHeight: '34px' }}>
          JavaScriptCore
        </div>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-ink)', fontFamily: 'var(--font-sans)', fontSize: '21px', lineHeight: '29px' }}>
          Runs the guest function.
        </div>
      </div>
      <div style={{ boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '14px', left: '896px', position: 'absolute', top: '476px' }}>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-paper)', fontFamily: 'var(--font-sans)', fontSize: '22px', lineHeight: '28px' }}>
          seccomp · restricted syscalls
        </div>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-paper)', fontFamily: 'var(--font-sans)', fontSize: '22px', lineHeight: '28px' }}>
          Empty network namespace
        </div>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-paper)', fontFamily: 'var(--font-sans)', fontSize: '22px', lineHeight: '28px' }}>
          Landlock · filesystem policy
        </div>
      </div>
      <div style={{ alignItems: 'center', boxSizing: 'border-box', display: 'flex', flexDirection: 'column', gap: '16px', left: '712px', position: 'absolute', top: '455px', width: '136px' }}>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-mint)', fontFamily: 'var(--font-mono)', fontSize: '18px', lineHeight: '24px' }}>
          IPC
        </div>
        <svg width="136" height="52" viewBox="0 0 136 52" xmlns="http://www.w3.org/2000/svg" style={{ display: 'inline-block', flexShrink: 0 }}>
          <path d="M0 12H136M124 2L136 12L124 22M136 40H0M12 30L0 40L12 50" fill="none" stroke="#CCF664" strokeWidth="2.5" />
        </svg>
      </div>
      <svg width="20" height="264" viewBox="0 0 20 264" xmlns="http://www.w3.org/2000/svg" style={{ position: 'absolute', left: '370px', top: '429px', display: 'inline-block' }}>
        <path d="M10 0V36M0 26L10 36L20 26M10 230V264M0 254L10 264L20 254" fill="none" stroke="#F7F3EA" strokeWidth="2.5" />
      </svg>
      <div style={{ alignItems: 'center', backgroundColor: 'var(--color-paper)', borderRadius: '12px', boxSizing: 'border-box', display: 'flex', height: '80px', left: '64px', padding: '24px', position: 'absolute', top: '706px', width: '632px' }}>
        <div style={{ boxSizing: 'border-box', color: 'var(--color-ink)', fontFamily: 'var(--font-sans)', fontSize: '22px', lineHeight: '30px' }}>
          Granted HTTPS destinations and read-only file paths
        </div>
      </div>
      <div style={{ boxSizing: 'border-box', color: 'var(--color-paper)', fontFamily: 'var(--font-sans)', fontSize: '20px', left: '864px', lineHeight: '29px', position: 'absolute', top: '705px', whiteSpace: 'pre-wrap', width: '512px' }}>
        One-shot and warm workers share this boundary.<br />Stateful sessions may retain guest memory.
      </div>
      <div style={{ boxSizing: 'border-box', color: 'var(--color-paper)', fontFamily: 'var(--font-sans)', fontSize: '18px', left: '64px', lineHeight: '25px', position: 'absolute', top: '828px' }}>
        Linux strict only. Compatibility mode disables these kernel layers. macOS differs. Android research runs in-process.
      </div>
    </div>
  );
}

