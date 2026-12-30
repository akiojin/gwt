import { useId } from "react";
import { DecisionOptions } from "./DecisionOptions.jsx";
import { say, said } from "../../../web/say.js";

// What an agent asks with the tool of its own. One question with one answer is
// settled by a press, and the box below takes the person's own words for it.
// Anything else is filled in first and sent as a whole.
function Choice({ asking, at, actions }) {
  const { question, multiple, options, words } = asking.questions[at];
  const name = useId(), { sessionId, busy } = asking;
  return (
    <fieldset className="agent-question" disabled={busy}>
      <legend className="task-talk__plain">{question}{multiple ? <small>{say`Choose one or more`}</small> : null}</legend>
      {options.map((option, index) => (
        <label key={index}>
          <input type={multiple ? "checkbox" : "radio"} name={name} checked={option.chosen} onChange={() => actions.chooseOption(sessionId, at, index)} />
          <span>{option.label}{option.recommended ? <small>{say`Recommended`}</small> : null}{option.effect ? <small>{option.effect}</small> : null}</span>
        </label>))}
      {multiple ? null : <label>
        <input type="radio" name={name} checked={words !== null} onChange={() => actions.writeAnswer(sessionId, at, "")} />
        <span>{say`In your own words`}</span></label>}
      {words === null ? null : <input type="text" className="task-talk__reason" autoFocus aria-label={say`Your own answer: ${question}`} value={words}
        onInput={event => actions.writeAnswer(sessionId, at, event.currentTarget.value)} />}
    </fieldset>
  );
}

export function AgentQuestion({ asking, actions }) {
  const { sessionId, onePress, questions, busy, error, ready } = asking;
  return (
    <section className="task-talk__question" data-agent-question={asking.id} aria-label={say`Needs your answer`}>
      <h2>{asking.name ? say`${asking.name} needs your answer` : say`Needs your answer`}</h2>
      {onePress ? <>
        <p className="task-talk__plain">{questions[0].question}</p>
        <DecisionOptions options={questions[0].options} busy={busy} onAnswer={index => actions.chooseOption(sessionId, 0, index)} />
      </> : <form onSubmit={event => { event.preventDefault(); actions.sendAnswers(sessionId); }}>
        {questions.map((question, at) => <Choice key={at} asking={asking} at={at} actions={actions} />)}
        <button type="submit" className="wizard-button primary" data-action="send-answers" disabled={!ready} aria-busy={busy || undefined}>{questions.length > 1 ? busy ? say`Sending the answers…` : say`Send the answers`
          : busy ? say`Sending the answer…` : say`Send the answer`}</button>
      </form>}
      {busy ? <p className="task-talk__quiet" role="status">{say`Sending your answer…`}</p> : null}
      {error ? <p className="task-talk__error" role="alert">{said(error)} <button type="button" className="text-button" data-action="question-terminal" onClick={() => actions.showTerminal(sessionId)}>{say`See its terminal`}</button></p> : null}
    </section>
  );
}
