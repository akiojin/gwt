import { Component, createRef } from "react";
import { mayMove, mayShowChange, placesOf, slideFrom } from "../hosts/motion.js";

// How long gwt may take to do what was pressed.
const ASKED_MS = 2000;

// A list whose rows slide when their order changes. `order` names the rows in
// their order: while it stays the same, nothing is measured. When the person
// asks for other rows, `scene` changes with it and the list is simply redrawn.
// `items` selects the rows where they are not the children.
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

  componentDidUpdate(_props, _state, places) {
    if (places) slideFrom(this.list.current, places, this.props.items);
  }

  press = () => { this.pressed = performance.now(); };

  render() {
    const { order: _order, scene: _scene, items: _items, as: List = "div", ...rest } = this.props;
    return <List ref={this.list} onClickCapture={this.press} onSubmitCapture={this.press} {...rest} />;
  }
}
