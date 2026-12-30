import { Component, createRef } from "react";
import { mayMove, mayShowChange, placesOf, slideFrom } from "../hosts/motion.js";
import { ASKED_MS, rowsChanged, steadyPress } from "../hosts/useSteadyPress.js";

// A list whose rows slide when their order changes. `order` names the rows in
// their order: while it stays the same, nothing is measured. When the person
// asks for other rows, `scene` changes with it and the list is simply redrawn.
// `items` selects the rows where they are not the children. In a `steady` list a
// double press never reaches the row that took the place of the pressed one.
export class MovingRows extends Component {
  list = createRef();
  pressed = -Infinity;

  getSnapshotBeforeUpdate(before) {
    const { order, scene, items } = this.props, list = this.list.current;
    if (before.order === order || before.scene !== scene) return null;
    // One press in the list always shows what it did; work that goes on does
    // so only after a calm time.
    const asked = performance.now() - this.pressed < ASKED_MS;
    this.pressed = -Infinity;
    return (asked ? mayMove : mayShowChange)(list?.ownerDocument?.defaultView) ? placesOf(list, items) : null;
  }

  componentDidUpdate(before, _state, places) {
    if (this.props.steady && before.order !== this.props.order) rowsChanged();
    if (places) slideFrom(this.list.current, places, this.props.items);
  }

  press = () => { this.pressed = performance.now(); };

  click = event => { if (!this.props.steady || !steadyPress(event)) this.press(); };

  // An answer of one's own words is sent with a key, and no button is pressed.
  key = event => { if (event.key === "Enter") this.press(); };

  render() {
    const { order: _order, scene: _scene, items: _items, steady: _steady, as: List = "div", ...rest } = this.props;
    return <List ref={this.list} onClickCapture={this.click} onSubmitCapture={this.press} onKeyDownCapture={this.key} {...rest} />;
  }
}
