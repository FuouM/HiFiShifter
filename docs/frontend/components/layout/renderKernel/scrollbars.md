# scrollbars.ts

Source: `frontend/src/components/layout/renderKernel/scrollbars.ts`

Timeline render kernel · self-drawn scrollbar geometry

## Main content

From "content size / viewport size / current scroll position / scroll limit", computes the scrollbar's track and thumb geometry, and provides thumb hit testing, thumb-drag displacement conversion and track-click jumping. The scrollbar itself is drawn with the DOM (drag hit-testing and hover state are cheapest that way), but the geometry is pure computation, made a separate module so it can be unit-tested.

## Purpose

After self-drawn scrolling replaced the native scroller, the scrollbar must also be self-drawn. The two boundaries most prone to error in the geometry are: `maxScrollPx = 0` (content shorter than one screen: the thumb should fill the track and not be draggable) and invalid `contentSize` (division by zero). This module converges these two kinds of case into explicit branches.

Beyond geometry it also takes on "the equivalent interactions of a native scrollbar": dragging the thumb and **clicking the track to page** — with the old native scrollbar the browser provided these, and after self-drawing each must be added back.

## Relationship with other modules

- Upstream: the host view reads values such as `contentWidthPx()/maxScrollLeft()` from `ScrollKernel` and then calls it.
- Downstream: the host writes the geometry into the `style` of the scrollbar DOM, uses `hitTestScrollbarThumb` to decide the drag start, and `scrollTargetFromTrackClick` to handle track clicks.
- Independence: pure function, depends on neither DOM nor React.
