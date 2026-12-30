import { Component, createRef } from "react";
import { holdMoves, mayMove, mayShowChange, placesOf, slideFrom } from "../hosts/motion.js";
import { followPress } from "../hosts/usePressHold.js";
import { ASKED_MS, rowsChanged, steadyPress } from "../hosts/useSteadyPress.js";

// A list whose rows slide when their order changes. `order` names the rows in
// their order: while it stays the same, nothing is measured. When the person
// asks for other rows, `scene` changes with it and the list is simply redrawn.
// `items` selects the rows where they are not the children. In a `steady` list a
// double press never reaches the row that took the place of the pressed one.
// In that one, and where rows `settle`, a row on its way takes no press.
//
// What is pressed stays under the pointer until it is let go: a new order waits
// so long, and rows on their way stand still.
export class MovingRows extends Component {
  list = createRef();
  pressed = -Infinity;
  // The order on the page. While a new one waits, `props` already names that.
  shown = this.props;
  holding = null;

  shouldComponentUpdate(next) {
    return !this.holding || next.order === this.shown.order || next.scene !== this.shown.scene;
  }

  getSnapshotBeforeUpdate() {
    const { order, scene, items } = this.props, { shown } = this, list = this.list.current;
    if (shown.order === order || shown.scene !== scene) return null;
    // One press in the list always shows what it did; work that goes on does
    // so only after a calm time.
    const asked = performance.now() - this.pressed < ASKED_MS;
    this.pressed = -Infinity;
    return (asked ? mayMove : mayShowChange)(list?.ownerDocument?.defaultView) ? placesOf(list, items) : null;
  }

  componentDidUpdate(_props, _state, places) {
    if (this.props.steady && this.shown.order !== this.props.order) rowsChanged();
    this.shown = this.props;
    if (places) slideFrom(this.list.current, places, this.props.items);
  }

  componentWillUnmount() { this.letGo(); }

  hold = () => {
    this.letGo();
    const { items, steady, settle } = this.props, list = this.list.current;
    // Rows that take no press on their way go on, or one press after another
    // would keep them from ever coming to rest.
    const goOn = steady || settle ? () => {} : holdMoves(list, items);
    const stop = followPress(list.ownerDocument.defaultView, () => {
      this.letGo();
      if (this.shown !== this.props) this.forceUpdate();
    });
    this.holding = () => { stop(); goOn(); };
  };

  letGo() {
    this.holding?.();
    this.holding = null;
  }

  press = () => { this.pressed = performance.now(); };

  click = event => { if (!this.props.steady || !steadyPress(event)) this.press(); };

  // An answer of one's own words is sent with a key, and no button is pressed.
  key = event => { if (event.key === "Enter") this.press(); };

  render() {
    const { order: _order, scene: _scene, items: _items, steady, settle, as: List = "div", ...rest } = this.props;
    return <List ref={this.list} data-settle={steady || settle ? "" : undefined} onPointerDownCapture={this.hold} onClickCapture={this.click} onSubmitCapture={this.press} onKeyDownCapture={this.key} {...rest} />;
  }
}
