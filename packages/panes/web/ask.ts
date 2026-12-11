/**
 * The question asked before an agent is ended (N-WP28): closing a pane, a tab's worth of
 * panes, or quitting Nazar while an agent runs in a terminal.
 *
 * **The shell decides; this page asks.** Whether anything would end, and every sentence of
 * the question, come from the shell (`apps/desktop/src/ending.rs`): it looks at the process
 * tree and the sessions the canvas sent, and words the question in the machine's language
 * from the canvas's locale files. This file draws it and says what the person answered.
 *
 * **The default is to end nothing.** The question opens with the keyboard on the button
 * that keeps them running; Escape, and anything that takes the question away, is that same
 * answer. Every name goes in as text, never as markup.
 */

/** A question, as the shell sends it. */
export interface Question {
  /** A quit's serial, which its answer names; 0 for a close. */
  readonly serial: number;
  readonly kind: 'close' | 'quit';
  readonly title: string;
  readonly agents: readonly string[];
  readonly end: string;
  readonly keep: string;
}

export interface AskElements {
  readonly dialog: HTMLDialogElement;
  readonly title: HTMLElement;
  readonly agents: HTMLElement;
  readonly end: HTMLButtonElement;
  readonly keep: HTMLButtonElement;
}

export class Asker {
  private pending: ((end: boolean) => void) | null = null;
  private shownKind: Question['kind'] | null = null;
  private shownSerial = 0;

  constructor(private readonly elements: AskElements) {
    elements.end.addEventListener('click', () => this.settle(true));
    elements.keep.addEventListener('click', () => this.settle(false));
    // Escape on a modal dialog cancels it; so does anything else that closes it. A close
    // event arrives a task late, so one that finds the dialog open again belongs to the
    // question before and answers nothing.
    elements.dialog.addEventListener('cancel', () => this.settle(false));
    elements.dialog.addEventListener('close', () => {
      if (!elements.dialog.open) this.settle(false);
    });
  }

  /** Whether a question is on screen. */
  get open(): boolean {
    return this.pending !== null;
  }

  /** What is on screen, for the acceptance script: words the shell sent, no terminal text. */
  get shown(): { readonly kind: Question['kind']; readonly serial: number; readonly title: string; readonly agents: string[] } | null {
    if (this.pending === null || this.shownKind === null) return null;
    return {
      kind: this.shownKind,
      serial: this.shownSerial,
      title: this.elements.title.textContent ?? '',
      agents: [...this.elements.agents.querySelectorAll('li')].map((one) => one.textContent ?? ''),
    };
  }

  /** The kind and serial of the question on screen. */
  isShowing(kind: Question['kind'], serial?: number): boolean {
    return this.pending !== null && this.shownKind === kind && (serial === undefined || this.shownSerial === serial);
  }

  /**
   * Ask, and answer whether to end them. A question already on screen is answered "keep"
   * first: there is one question at a time, and the newer one is the one that matters.
   */
  ask(question: Question): Promise<boolean> {
    this.settle(false);
    const { dialog, title, agents, end, keep } = this.elements;
    title.textContent = question.title;
    agents.replaceChildren(
      ...question.agents.map((line) => {
        const item = document.createElement('li');
        item.textContent = line;
        return item;
      }),
    );
    end.textContent = question.end;
    keep.textContent = question.keep;
    dialog.dataset['kind'] = question.kind;
    this.shownKind = question.kind;
    this.shownSerial = question.serial;
    const answer = new Promise<boolean>((resolve) => {
      this.pending = resolve;
    });
    if (!dialog.open) dialog.showModal();
    keep.focus();
    return answer;
  }

  /** Take the question away without ending anything. */
  dismiss(): void {
    this.settle(false);
  }

  private settle(end: boolean): void {
    const resolve = this.pending;
    if (resolve === null) return;
    this.pending = null;
    this.shownKind = null;
    if (this.elements.dialog.open) this.elements.dialog.close();
    resolve(end);
  }
}
